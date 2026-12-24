// Modul Auto Fish Sneak (port dari autofish-sneak-26 / Fabric client-side):
// Memancing berbasis action bar & title minigame:
// - Deteksi gigitan lewat action bar ("right click now")
// - Filter tipe ikan lewat 1 setelan multi-select `keep_types` (yang dipilih = diambil, sisanya = cancel F)
// - Minigame tarik cepat: bisa pakai Sneak dan Klik Kanan sekaligus (+ hindari jebakan stop keduanya)
// - Trik 2 pancingan: lempar pakai pancingan stat terendah, lalu pindah ke stat tertinggi di hotbar
// - Item luck otomatis: pindah slot -> tunggu sinkron -> klik kanan -> cek MobEffect::Luck / timer

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use azalea::core::direction::Direction;
use azalea::entity::inventory::Inventory;
use azalea::entity::ActiveEffects;
use azalea::prelude::*;
use azalea::protocol::packets::game::{
    s_interact::InteractionHand,
    s_player_action::{Action as PlayerAction, ServerboundPlayerAction},
    s_swing::ServerboundSwing,
    ClientboundGamePacket,
};
use azalea::registry::builtin::{EntityKind, MobEffect};
use azalea::BlockPos;
use azalea_inventory::ItemStack;
use regex::Regex;
use serde_json::{json, Value};

use super::monitor::Soft;
use super::{Def, Setting};
use crate::settings;

const ID: &str = "autofishsneak";
const NEVER: i64 = -1_000_000;
const LUCK_SYNC_TICKS: i64 = 3;
const LUCK_BACK_TICKS: i64 = 6;

pub const FISH_TYPES: &[&str] = &[
    "junk",
    "bait",
    "vanilla",
    "common",
    "rare",
    "epic",
    "legendary",
    "divine",
];

pub fn options_of(key: &str) -> &'static [&'static str] {
    match key {
        "keep_types" => FISH_TYPES,
        _ => &[],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Cast,
    SwapWait,
    WaitBite,
    LuckUse,
    LuckBack,
    WaitType,
    WaitCatch,
    Minigame,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingAction {
    ReelToWaitType,
    AcceptToWaitCatch,
    CancelToCast,
}

struct Inner {
    was_enabled: bool,
    state: State,
    tick: i64,
    state_enter_tick: i64,
    pending: Option<(i64, PendingAction)>,
    home_slot: usize,
    high_slot: Option<usize>,
    luck_slot: Option<usize>,
    last_luck_tick: i64,
    luck_skip: bool,
    luck_fails: u32,
    luck_retry_tick: i64,
    luck_missing_logged: bool,
    sneak_down: bool,
    sneak_phase_left: i64,
    click_cooldown: i64,
    last_title: String,
    title_tick: i64,
    bite_tick: i64,
    catch_tick: i64,
    trap_until: i64,
    last_dbg_bar: String,
    last_pause_reason: &'static str,
    canceled_bobber_id: i32,
}

impl Inner {
    /// Pindah state tanpa memanggil `settings`/`crate::log` saat mutex masih dikunci.
    fn enter(&mut self, s: State, logs: &mut Vec<String>) {
        let prev = self.state;
        self.state = s;
        self.state_enter_tick = self.tick;
        if s == State::Minigame {
            self.sneak_down = false;
            self.sneak_phase_left = 0;
            self.click_cooldown = 0;
        }
        if prev != s {
            logs.push(format!(
                "t={} state {:?} -> {:?} (bobber={}, bite_t={}, title_t={}, catch_t={})",
                self.tick, prev, s, bobber_alive(), self.bite_tick, self.title_tick, self.catch_tick
            ));
        }
        if s == State::WaitBite
            && self.bite_tick > NEVER / 2
            && self.tick - self.bite_tick <= 100
            && self.bite_tick < self.state_enter_tick
        {
            logs.push(format!(
                "t={} WARN masuk WaitBite tapi ada gigitan terbaru yang tertelan! bite_t={} < enter_t={}",
                self.tick, self.bite_tick, self.state_enter_tick
            ));
        }
    }

    fn reset_luck(&mut self) {
        self.luck_slot = None;
        self.luck_skip = false;
        self.luck_fails = 0;
        self.last_luck_tick = NEVER;
        self.luck_retry_tick = NEVER;
        self.luck_missing_logged = false;
    }

    fn reset_signals(&mut self) {
        self.pending = None;
        self.reset_luck();
        self.sneak_down = false;
        self.sneak_phase_left = 0;
        self.click_cooldown = 0;
        self.title_tick = NEVER;
        self.bite_tick = NEVER;
        self.catch_tick = NEVER;
        self.trap_until = NEVER;
        self.last_title.clear();
        self.last_dbg_bar.clear();
        self.last_pause_reason = "";
        self.canceled_bobber_id = 0;
    }
}

static STATE: Mutex<Inner> = Mutex::new(Inner {
    was_enabled: false,
    state: State::Cast,
    tick: 0,
    state_enter_tick: 0,
    pending: None,
    home_slot: 0,
    high_slot: None,
    luck_slot: None,
    last_luck_tick: NEVER,
    luck_skip: false,
    luck_fails: 0,
    luck_retry_tick: NEVER,
    luck_missing_logged: false,
    sneak_down: false,
    sneak_phase_left: 0,
    click_cooldown: 0,
    last_title: String::new(),
    title_tick: NEVER,
    bite_tick: NEVER,
    catch_tick: NEVER,
    trap_until: NEVER,
    last_dbg_bar: String::new(),
    last_pause_reason: "",
    canceled_bobber_id: 0,
});

fn lock_state() -> MutexGuard<'static, Inner> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

static MY_ENTITY_ID: AtomicI32 = AtomicI32::new(0);
static BOBBER_ID: AtomicI32 = AtomicI32::new(0);
static BUSY: AtomicBool = AtomicBool::new(false);
static RAND_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn def() -> Def {
    Def {
        id: ID,
        title: "Auto Fish Sneak",
        desc: "Auto fish minigame berbasis action bar & title: filter tipe ikan multi-select, tarik pakai Sneak + Klik Kanan (+ hindari jebakan), trik 2 pancingan, dan item luck. Jangan aktifkan bersamaan dengan Auto Fish suara.",
        enabled: false,
        settings: vec![
            Setting {
                key: "keep_types",
                label: "Tipe ikan diambil (sisanya dilewati / cancel F)",
                kind: "multi",
                default: json!(["rare", "epic", "legendary", "divine"]),
            },
            Setting { key: "minigame_sneak", label: "Tarik minigame pakai sneak", kind: "boolean", default: json!(true) },
            Setting { key: "minigame_right_click", label: "Tarik minigame pakai klik kanan", kind: "boolean", default: json!(true) },
            Setting { key: "minigame_click_interval_ticks", label: "Jeda klik kanan minigame (tick, 1=50ms)", kind: "number", default: json!(2) },
            Setting { key: "timeout_seconds", label: "Timeout tahap type/catch (detik)", kind: "number", default: json!(30) },
            Setting { key: "bite_wait_max_seconds", label: "Batas tunggu gigitan (detik)", kind: "number", default: json!(180) },
            Setting { key: "minigame_max_seconds", label: "Batas durasi minigame (detik)", kind: "number", default: json!(120) },
            Setting { key: "action_delay_min_ticks", label: "Jeda aksi min (tick, 1=50ms)", kind: "number", default: json!(1) },
            Setting { key: "action_delay_max_ticks", label: "Jeda aksi maks (tick)", kind: "number", default: json!(3) },
            Setting { key: "cast_delay_ticks", label: "Jeda lempar ulang (tick)", kind: "number", default: json!(4) },
            Setting { key: "sneak_down_min_ticks", label: "Lama tahan sneak min (tick)", kind: "number", default: json!(1) },
            Setting { key: "sneak_down_max_ticks", label: "Lama tahan sneak maks (tick)", kind: "number", default: json!(2) },
            Setting { key: "sneak_up_min_ticks", label: "Lama lepas sneak min (tick)", kind: "number", default: json!(1) },
            Setting { key: "sneak_up_max_ticks", label: "Lama lepas sneak maks (tick)", kind: "number", default: json!(2) },
            Setting { key: "trap_pause_ticks", label: "Jeda berhenti saat jebakan (tick)", kind: "number", default: json!(20) },
            Setting { key: "catch_grace_ticks", label: "Toleransi action bar catch hilang (tick)", kind: "number", default: json!(20) },
            Setting { key: "blank_ends_catch", label: "Action bar kosong langsung akhiri minigame", kind: "boolean", default: json!(true) },
            Setting { key: "bite_text", label: "Teks action bar ikan gigit", kind: "text", default: json!("right click now") },
            Setting { key: "catch_text", label: "Teks action bar minigame aktif", kind: "text", default: json!("catch") },
            Setting { key: "trap_phrases", label: "Frasa jebakan stop tarik (pisah koma)", kind: "text", default: json!("not sneak, dont sneak") },
            Setting { key: "rod_swap_enabled", label: "Trik 2 pancingan (lemah -> kuat)", kind: "boolean", default: json!(false) },
            Setting { key: "rod_stat", label: "Stat lore pancingan (mis. lure speed / luck)", kind: "text", default: json!("lure speed") },
            Setting { key: "rod_swap_delay_ticks", label: "Jeda pindah ke pancingan kuat (tick)", kind: "number", default: json!(6) },
            Setting { key: "luck_enabled", label: "Auto pakai item luck di hotbar", kind: "boolean", default: json!(false) },
            Setting { key: "luck_item_words", label: "Kata di nama/lore item luck (pisah koma)", kind: "text", default: json!("luck effect") },
            Setting { key: "luck_while_waiting", label: "Boleh pakai luck saat menunggu gigitan", kind: "boolean", default: json!(true) },
            Setting { key: "luck_min_remaining_seconds", label: "Pakai ulang jika sisa efek < (detik)", kind: "number", default: json!(0) },
            Setting { key: "luck_timer_mode", label: "Mode timer luck (tanpa cek efek)", kind: "boolean", default: json!(false) },
            Setting { key: "luck_refresh_seconds", label: "Interval timer luck (detik, min 5)", kind: "number", default: json!(28) },
            Setting { key: "debug_log", label: "Log debug (state, action bar, title, aksi)", kind: "boolean", default: json!(true) },
        ],
    }
}

#[allow(dead_code)]
pub fn is_busy() -> bool {
    BUSY.load(Ordering::SeqCst)
}

fn dbg(msg: impl std::fmt::Display) {
    if settings::get_bool(ID, "debug_log") {
        crate::log(format!("autofishsneak[dbg]: {msg}"));
    }
}

fn flush_dbg(logs: Vec<String>) {
    if logs.is_empty() || !settings::get_bool(ID, "debug_log") {
        return;
    }
    for msg in logs {
        crate::log(format!("autofishsneak[dbg]: {msg}"));
    }
}

fn rand_range(min: i64, max: i64) -> i64 {
    let lo = min.max(0);
    let hi = max.max(lo);
    if lo == hi {
        return lo;
    }
    let span = (hi - lo + 1) as u64;
    let seq = RAND_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| {
            (d.subsec_nanos() as u64)
                ^ d.as_secs().wrapping_mul(6364136223846793005)
                ^ seq.wrapping_mul(1442695040888963407)
        })
        .unwrap_or(1234567 ^ seq);
    lo + (nanos % span) as i64
}

fn strip_section_codes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            let _ = chars.next();
            continue;
        }
        out.push(c);
    }
    out
}

fn norm_str(s: &str) -> String {
    let cleaned = strip_section_codes(&crate::clean(s));
    cleaned
        .to_lowercase()
        .replace('\'', "")
        .replace('\u{2019}', "")
}

fn split_norm_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(norm_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn split_words_lower(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| strip_section_codes(&crate::clean(s)).trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn selected_keep_types() -> Vec<String> {
    match settings::get(ID, "keep_types") {
        Value::Array(arr) => arr
            .into_iter()
            .filter_map(|v| v.as_str().map(norm_str))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Value::String(s) => split_norm_list(&s),
        _ => Vec::new(),
    }
}

fn contains_any(s: &str, words: &[String]) -> bool {
    words.iter().any(|w| !w.is_empty() && s.contains(w.as_str()))
}

fn is_fail_title(s: &str) -> bool {
    let t = s.trim();
    t.contains("fish escaped") || t.contains("failed!") || t.contains("fishing canceled")
}

fn cfg_int(key: &str, min: i64) -> i64 {
    (settings::get_f64(ID, key) as i64).max(min)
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

fn bobber_alive() -> bool {
    BOBBER_ID.load(Ordering::SeqCst) != 0
}

fn has_open_menu(bot: &Client) -> bool {
    super::monitor::handle_of(bot)
        .map(|h| h.id() != 0)
        .unwrap_or(false)
}

/// Pastikan selalu membaca slot dari inventory pemain (id == 0).
/// Menghindari `container_menu.clone().unwrap()` di Azalea saat menu non-0 baru terbuka/tutup.
fn player_slots(bot: &Client) -> Option<Vec<ItemStack>> {
    let h = super::monitor::handle_of(bot)?;
    if h.id() != 0 {
        return None;
    }
    h.slots()
}

fn is_fishing_rod(item: &ItemStack) -> bool {
    item.is_present() && super::monitor::item_name(item) == "fishing_rod"
}

fn is_holding_rod(bot: &Client, slot: usize) -> bool {
    player_slots(bot)
        .and_then(|slots| slots.get(36 + slot).map(is_fishing_rod))
        .unwrap_or(false)
}

fn find_any_rod_slot(bot: &Client) -> Option<usize> {
    let slots = player_slots(bot)?;
    (0..9usize).find(|&hb| slots.get(36 + hb).map(is_fishing_rod).unwrap_or(false))
}

fn held_slot(bot: &Client) -> usize {
    bot.selected_hotbar_slot().soft().unwrap_or(0).min(8) as usize
}

fn select_slot(bot: &Client, slot: usize) {
    // Hindari panic `query.get_mut(entity).unwrap()` di observer `handle_set_selected_hotbar_slot_event` Azalea
    // bila komponen `Inventory` belum terpasang pada entity bot.
    if slot < 9 && bot.component::<Inventory>().is_ok() {
        let _ = bot.set_selected_hotbar_slot(slot as u8);
    }
}

fn use_rod(bot: &Client) {
    super::autoeat::send_use_main_hand(bot);
    bot.write_packet(ServerboundSwing {
        hand: InteractionHand::MainHand,
    });
}

fn swap_hands(bot: &Client) {
    bot.write_packet(ServerboundPlayerAction {
        action: PlayerAction::SwapItemWithOffhand,
        pos: BlockPos::ZERO,
        direction: Direction::Down,
        seq: 0,
    });
}

fn set_sneak(bot: &Client, want: bool) {
    let _ = bot.set_crouching(want);
}

fn item_label(item: &ItemStack) -> String {
    let Some(d) = item.as_present() else {
        return String::new();
    };
    let name = super::monitor::item_name(item);
    let label = strip_section_codes(&crate::clean(&super::monitor::extra_of(None, &name, d).label));
    if label.trim().is_empty() {
        name
    } else {
        label
    }
}

fn lore_blob(item: &ItemStack) -> String {
    let Some(d) = item.as_present() else {
        return String::new();
    };
    let name = super::monitor::item_name(item);
    let x = super::monitor::extra_of(None, &name, d);
    let mut out = strip_section_codes(&crate::clean(&x.label)).to_lowercase();
    for spans in &x.lore {
        out.push('\n');
        out.push_str(
            &strip_section_codes(&crate::clean(&super::monitor::plain_of_spans(spans)))
                .to_lowercase(),
        );
    }
    out
}

fn stat_of(item: &ItemStack, stat: &str, re: &Regex) -> Option<f64> {
    if stat.is_empty() {
        return None;
    }
    let blob = lore_blob(item);
    let cap = re.captures(&blob)?;
    cap.get(1)?.as_str().parse::<f64>().ok()
}

/// Cari pancingan terlemah dan terkuat di hotbar. Return `Some((slot_lemah, slot_kuat))`.
fn pick_rods(bot: &Client, stat: &str) -> Option<(usize, usize)> {
    let stat = stat.trim().to_lowercase();
    if stat.is_empty() {
        return None;
    }
    let pat = format!(r"{}[^0-9+\-\n]*([+-]?\d+(?:\.\d+)?)", regex::escape(&stat));
    let re = Regex::new(&pat).ok()?;
    let slots = player_slots(bot)?;

    let mut low: Option<(usize, f64)> = None;
    let mut high: Option<(usize, f64)> = None;
    for hb in 0..9usize {
        let Some(st) = slots.get(36 + hb) else { continue };
        if !is_fishing_rod(st) {
            continue;
        }
        let Some(v) = stat_of(st, &stat, &re) else { continue };
        if low.map(|(_, lv)| v < lv).unwrap_or(true) {
            low = Some((hb, v));
        }
        if high.map(|(_, hv)| v > hv).unwrap_or(true) {
            high = Some((hb, v));
        }
    }
    let (low_slot, _) = low?;
    let (high_slot, _) = high?;
    if low_slot == high_slot {
        return None;
    }
    Some((low_slot, high_slot))
}

fn find_luck_slot(bot: &Client, words: &[String]) -> Option<(usize, String)> {
    if words.is_empty() {
        return None;
    }
    let slots = player_slots(bot)?;
    for hb in 0..9usize {
        let Some(st) = slots.get(36 + hb) else { continue };
        if !st.is_present() || is_fishing_rod(st) {
            continue;
        }
        let blob = lore_blob(st);
        if contains_any(&blob, words) {
            return Some((hb, item_label(st)));
        }
    }
    None
}

fn active_effects_summary(bot: &Client) -> String {
    let Ok(active) = bot.component::<ActiveEffects>() else {
        return "tidak terbaca".into();
    };
    if active.0.is_empty() {
        return "kosong".into();
    }
    let mut list: Vec<String> = active
        .0
        .iter()
        .map(|(eff, data)| {
            let id = eff.to_string();
            let short = id.strip_prefix("minecraft:").unwrap_or(&id);
            format!("{short}({}t)", data.duration)
        })
        .collect();
    list.sort();
    list.join(", ")
}

fn luck_effect_duration_ticks(bot: &Client) -> Option<i32> {
    let active = bot.component::<ActiveEffects>().ok()?;
    if let Some(data) = active.get(MobEffect::Luck) {
        return Some(data.duration);
    }
    for (eff, data) in &active.0 {
        let raw_id = eff.to_string().to_lowercase();
        let short = raw_id.strip_prefix("minecraft:").unwrap_or(&raw_id);
        if short == "luck" {
            return Some(data.duration);
        }
    }
    None
}

/// Evaluasi dan jalankan persiapan item luck tanpa memegang mutex `STATE` saat memanggil API `bot`/`settings`/`crate::log`.
fn try_luck(
    bot: &Client,
    tick: i64,
    last_luck_tick: i64,
    luck_skip: bool,
    mut luck_fails: u32,
    luck_retry_tick: i64,
    luck_missing_logged: bool,
) -> bool {
    if !settings::get_bool(ID, "luck_enabled") || luck_skip || tick < luck_retry_tick {
        return false;
    }
    if tick - last_luck_tick < 40 {
        return false;
    }

    let timer_mode = settings::get_bool(ID, "luck_timer_mode");
    let needed = if timer_mode {
        let refresh = cfg_int("luck_refresh_seconds", 5);
        tick - last_luck_tick >= refresh * 20
    } else if let Some(dur) = luck_effect_duration_ticks(bot) {
        luck_fails = 0;
        let mut inner = lock_state();
        inner.luck_fails = 0;
        drop(inner);
        if dur < 0 {
            // durasi -1 = permanen
            false
        } else {
            let min_rem = cfg_int("luck_min_remaining_seconds", 0);
            (dur as i64) < min_rem * 20
        }
    } else {
        true
    };

    if !needed {
        return false;
    }

    let mut info_logs: Vec<String> = Vec::new();
    let mut dbg_logs: Vec<String> = Vec::new();

    if last_luck_tick > NEVER / 2 && tick - last_luck_tick < 200 {
        luck_fails += 1;
        let summary = active_effects_summary(bot);
        if luck_fails >= 3 {
            let mut inner = lock_state();
            inner.luck_fails = luck_fails;
            inner.luck_skip = true;
            drop(inner);
            crate::log(format!(
                "autofishsneak: efek luck tidak muncul setelah 3x dipakai (efek aktif: [{summary}]), fitur luck dimatikan"
            ));
            return false;
        }
        info_logs.push(format!(
            "autofishsneak: efek luck belum terdeteksi ({luck_fails}/3, efek aktif: [{summary}])"
        ));
    }

    let words = split_words_lower(&settings::get_str(ID, "luck_item_words"));
    let Some((slot, label)) = find_luck_slot(bot, &words) else {
        let mut inner = lock_state();
        inner.luck_fails = luck_fails;
        inner.luck_retry_tick = tick + 200;
        let should_log = !inner.luck_missing_logged;
        inner.luck_missing_logged = true;
        drop(inner);
        for msg in info_logs {
            crate::log(msg);
        }
        if should_log && !luck_missing_logged {
            crate::log("autofishsneak: item luck belum ditemukan di hotbar, akan dicek ulang otomatis");
        }
        return false;
    };

    {
        let mut inner = lock_state();
        inner.luck_fails = luck_fails;
        inner.luck_retry_tick = NEVER;
        inner.luck_missing_logged = false;
        inner.luck_slot = Some(slot);
        inner.enter(State::LuckUse, &mut dbg_logs);
    }
    for msg in info_logs {
        crate::log(msg);
    }
    flush_dbg(dbg_logs);
    select_slot(bot, slot);
    crate::log(format!(
        "autofishsneak: pindah ke slot {} ({label}) untuk pakai item luck",
        slot + 1
    ));
    true
}

fn schedule(action: PendingAction, min_d: i64, max_d: i64) {
    let mut dbg_logs = Vec::new();
    {
        let mut inner = lock_state();
        let at = inner.tick + rand_range(min_d, max_d);
        inner.pending = Some((at, action));
        dbg_logs.push(format!(
            "t={} schedule {:?} pada tick {} (state={:?})",
            inner.tick, action, at, inner.state
        ));
    }
    flush_dbg(dbg_logs);
}

fn apply_trap(s: &str, phrases: &[String], pause: i64) {
    if !contains_any(s, phrases) {
        return;
    }
    let log_msg = {
        let mut inner = lock_state();
        inner.trap_until = inner.tick + pause;
        format!(
            "t={} TRAP terdeteksi ({:?}) -> stop sampai t={}",
            inner.tick, s, inner.trap_until
        )
    };
    dbg(log_msg);
}

fn handle_action_bar(src: &str, text: &str) {
    let s = norm_str(text);
    let bite_text = norm_str(&settings::get_str(ID, "bite_text"));
    let catch_text = norm_str(&settings::get_str(ID, "catch_text"));
    let blank_ends = settings::get_bool(ID, "blank_ends_catch");
    let bite_hit = !bite_text.is_empty() && s.contains(&bite_text);
    let catch_hit = !catch_text.is_empty() && s.contains(&catch_text);

    let log_msg = {
        let mut inner = lock_state();
        let msg = if bite_hit {
            inner.bite_tick = inner.tick;
            Some(format!(
                "t={} BITE [{src}] state={:?} bobber={} text={:?}",
                inner.tick, inner.state, bobber_alive(), s
            ))
        } else if s != inner.last_dbg_bar && !s.trim().is_empty() && inner.state != State::Minigame {
            Some(format!(
                "t={} bar [{src}] state={:?} bobber={} text={:?}",
                inner.tick, inner.state, bobber_alive(), s
            ))
        } else {
            None
        };
        inner.last_dbg_bar = s.clone();
        if catch_hit {
            inner.catch_tick = inner.tick;
        } else if blank_ends && s.trim().is_empty() {
            inner.catch_tick = NEVER;
        }
        msg
    };
    if let Some(m) = log_msg {
        dbg(m);
    }
}

pub fn on_packet(bot: &Client, packet: &ClientboundGamePacket) {
    match packet {
        ClientboundGamePacket::Login(p) => {
            MY_ENTITY_ID.store(p.player_id.0, Ordering::SeqCst);
            BOBBER_ID.store(0, Ordering::SeqCst);
            let mut dbg_logs = Vec::new();
            {
                let mut inner = lock_state();
                inner.reset_signals();
                inner.enter(State::Cast, &mut dbg_logs);
            }
            flush_dbg(dbg_logs);
            return;
        }
        ClientboundGamePacket::StartConfiguration(_) | ClientboundGamePacket::Respawn(_) => {
            BOBBER_ID.store(0, Ordering::SeqCst);
            let mut dbg_logs = Vec::new();
            {
                let mut inner = lock_state();
                inner.reset_signals();
                inner.enter(State::Cast, &mut dbg_logs);
            }
            flush_dbg(dbg_logs);
            return;
        }
        ClientboundGamePacket::AddEntity(p) => {
            if p.entity_type == EntityKind::FishingBobber {
                let my_id = my_entity_id(bot);
                if my_id != 0 && p.data == my_id {
                    BOBBER_ID.store(p.id.0, Ordering::SeqCst);
                    if settings::enabled(ID) {
                        dbg(format!("bobber spawn id={}", p.id.0));
                    }
                }
            }
            return;
        }
        ClientboundGamePacket::RemoveEntities(p) => {
            let bid = BOBBER_ID.load(Ordering::SeqCst);
            if bid != 0 && p.entity_ids.iter().any(|e| e.0 == bid) {
                BOBBER_ID.store(0, Ordering::SeqCst);
                let mut dbg_logs = Vec::new();
                {
                    let mut inner = lock_state();
                    if inner.canceled_bobber_id == bid {
                        inner.canceled_bobber_id = 0;
                    }
                    if let Some((_, act)) = inner.pending {
                        if matches!(act, PendingAction::ReelToWaitType | PendingAction::AcceptToWaitCatch) {
                            inner.pending = None;
                            inner.bite_tick = NEVER;
                            dbg_logs.push(format!("t={} batal {:?} karena bobber remove id={bid}", inner.tick, act));
                            inner.enter(State::Cast, &mut dbg_logs);
                        }
                    }
                }
                if settings::enabled(ID) {
                    dbg(format!("bobber remove id={bid}"));
                }
                flush_dbg(dbg_logs);
            }
            return;
        }
        _ => {}
    }

    if !settings::enabled(ID) {
        return;
    }

    match packet {
        ClientboundGamePacket::SetTitleText(p) => {
            let s = norm_str(&p.text.to_string());
            let phrases = split_norm_list(&settings::get_str(ID, "trap_phrases"));
            let pause = cfg_int("trap_pause_ticks", 0);
            let title_log = {
                let mut inner = lock_state();
                inner.last_title = s.clone();
                inner.title_tick = inner.tick;
                if !s.trim().is_empty() {
                    Some(format!("t={} title state={:?} text={:?}", inner.tick, inner.state, s))
                } else {
                    None
                }
            };
            if let Some(m) = title_log {
                dbg(m);
            }
            apply_trap(&s, &phrases, pause);
        }
        ClientboundGamePacket::SetSubtitleText(p) => {
            let s = norm_str(&p.text.to_string());
            let phrases = split_norm_list(&settings::get_str(ID, "trap_phrases"));
            let pause = cfg_int("trap_pause_ticks", 0);
            apply_trap(&s, &phrases, pause);
        }
        ClientboundGamePacket::SetActionBarText(p) => {
            let text = p.text.to_string();
            handle_action_bar("ActionBar", &text);
        }
        ClientboundGamePacket::SystemChat(p) if p.overlay => {
            let text = p.content.to_string();
            handle_action_bar("Overlay", &text);
        }
        _ => {}
    }
}

fn do_cancel(bot: &Client) {
    let mut dbg_logs = Vec::new();
    {
        let mut inner = lock_state();
        dbg_logs.push(format!(
            "t={} do_cancel dari {:?} (in_state={})",
            inner.tick,
            inner.state,
            inner.tick - inner.state_enter_tick
        ));
        inner.sneak_down = false;
        inner.click_cooldown = 0;
        inner.bite_tick = NEVER;
        inner.canceled_bobber_id = BOBBER_ID.load(Ordering::SeqCst);
        inner.enter(State::Cast, &mut dbg_logs);
    }
    flush_dbg(dbg_logs);
    set_sneak(bot, false);
    swap_hands(bot);
}

#[derive(Clone)]
struct TickSnap {
    tick: i64,
    state: State,
    state_enter_tick: i64,
    pending: Option<(i64, PendingAction)>,
    home_slot: usize,
    high_slot: Option<usize>,
    luck_slot: Option<usize>,
    last_luck_tick: i64,
    luck_skip: bool,
    luck_fails: u32,
    luck_retry_tick: i64,
    luck_missing_logged: bool,
    sneak_down: bool,
    sneak_phase_left: i64,
    click_cooldown: i64,
    last_title: String,
    title_tick: i64,
    bite_tick: i64,
    catch_tick: i64,
    trap_until: i64,
    canceled_bobber_id: i32,
}

fn set_state(s: State) {
    let mut dbg_logs = Vec::new();
    {
        let mut inner = lock_state();
        inner.enter(s, &mut dbg_logs);
    }
    flush_dbg(dbg_logs);
}

pub async fn on_event(bot: &Client, event: &Event) {
    match event {
        Event::Login | Event::Spawn => {
            if let Ok(id) = bot.minecraft_id() {
                MY_ENTITY_ID.store(id.0, Ordering::SeqCst);
            }
            BOBBER_ID.store(0, Ordering::SeqCst);
            let mut dbg_logs = Vec::new();
            {
                let mut inner = lock_state();
                inner.reset_signals();
                inner.enter(State::Cast, &mut dbg_logs);
            }
            BUSY.store(false, Ordering::SeqCst);
            flush_dbg(dbg_logs);
        }
        Event::Tick => {
            let enabled = settings::enabled(ID);
            let (tick, was_enabled, home_prev) = {
                let mut inner = lock_state();
                inner.tick += 1;
                (inner.tick, inner.was_enabled, inner.home_slot)
            };

            if enabled && !was_enabled {
                let cur = held_slot(bot);
                let detected = if is_holding_rod(bot, cur) {
                    cur
                } else if let Some(s) = find_any_rod_slot(bot) {
                    select_slot(bot, s);
                    crate::log(format!("autofishsneak: otomatis pilih pancingan di slot {}", s + 1));
                    s
                } else {
                    crate::log("autofishsneak: pancingan belum ditemukan di hotbar, menunggu...");
                    cur
                };
                let mut dbg_logs = Vec::new();
                {
                    let mut inner = lock_state();
                    inner.was_enabled = true;
                    inner.pending = None;
                    inner.home_slot = detected;
                    inner.high_slot = None;
                    inner.reset_luck();
                    inner.last_pause_reason = "";
                    inner.enter(State::Cast, &mut dbg_logs);
                }
                flush_dbg(dbg_logs);
                crate::log(format!("autofishsneak: ON (home slot {})", detected + 1));
            } else if !enabled && was_enabled {
                {
                    let mut inner = lock_state();
                    inner.was_enabled = false;
                    inner.pending = None;
                    inner.luck_slot = None;
                    inner.sneak_down = false;
                }
                set_sneak(bot, false);
                if home_prev < 9 {
                    select_slot(bot, home_prev);
                }
                BUSY.store(false, Ordering::SeqCst);
                crate::log("autofishsneak: OFF");
                return;
            }

            if !enabled {
                BUSY.store(false, Ordering::SeqCst);
                return;
            }

            let pause_reason = if super::relogin::is_transferring() {
                "relogin"
            } else if super::shopscanner::is_busy() {
                "shopscanner"
            } else if super::autoeat::is_busy() {
                "autoeat"
            } else if has_open_menu(bot) {
                "menu"
            } else {
                ""
            };
            if !pause_reason.is_empty() {
                let (log_msg, clear_sneak) = {
                    let mut inner = lock_state();
                    let msg = if inner.last_pause_reason != pause_reason {
                        inner.last_pause_reason = pause_reason;
                        Some(format!("t={} PAUSE karena {pause_reason} (state={:?})", inner.tick, inner.state))
                    } else {
                        None
                    };
                    let cs = inner.sneak_down;
                    if cs {
                        inner.sneak_down = false;
                    }
                    (msg, cs)
                };
                if let Some(m) = log_msg {
                    dbg(m);
                }
                if clear_sneak {
                    set_sneak(bot, false);
                }
                BUSY.store(false, Ordering::SeqCst);
                return;
            }

            let (resume_log, snap) = {
                let mut inner = lock_state();
                let rlog = if !inner.last_pause_reason.is_empty() {
                    let prev = inner.last_pause_reason;
                    inner.last_pause_reason = "";
                    Some(format!("t={} RESUME dari {prev} (state={:?})", inner.tick, inner.state))
                } else {
                    None
                };
                let s = TickSnap {
                    tick: inner.tick,
                    state: inner.state,
                    state_enter_tick: inner.state_enter_tick,
                    pending: inner.pending,
                    home_slot: inner.home_slot,
                    high_slot: inner.high_slot,
                    luck_slot: inner.luck_slot,
                    last_luck_tick: inner.last_luck_tick,
                    luck_skip: inner.luck_skip,
                    luck_fails: inner.luck_fails,
                    luck_retry_tick: inner.luck_retry_tick,
                    luck_missing_logged: inner.luck_missing_logged,
                    sneak_down: inner.sneak_down,
                    sneak_phase_left: inner.sneak_phase_left,
                    click_cooldown: inner.click_cooldown,
                    last_title: inner.last_title.clone(),
                    title_tick: inner.title_tick,
                    bite_tick: inner.bite_tick,
                    catch_tick: inner.catch_tick,
                    trap_until: inner.trap_until,
                    canceled_bobber_id: inner.canceled_bobber_id,
                };
                (rlog, s)
            };
            if let Some(m) = resume_log {
                dbg(m);
            }

            BUSY.store(
                matches!(
                    snap.state,
                    State::SwapWait
                        | State::LuckUse
                        | State::LuckBack
                        | State::WaitType
                        | State::WaitCatch
                        | State::Minigame
                ) || snap.pending.is_some(),
                Ordering::SeqCst,
            );

            // Jalankan aksi terjadwal (dengan jeda acak min..max tick)
            if let Some((at, action)) = snap.pending {
                if tick >= at {
                    let bobber_id = BOBBER_ID.load(Ordering::SeqCst);
                    let bobber_now = bobber_id != 0;
                    let mut dbg_logs = Vec::new();
                    let mut run_action = true;
                    {
                        let mut inner = lock_state();
                        inner.pending = None;
                        if matches!(action, PendingAction::ReelToWaitType | PendingAction::AcceptToWaitCatch)
                            && !bobber_now
                        {
                            run_action = false;
                            inner.bite_tick = NEVER;
                            dbg_logs.push(format!(
                                "t={} batal {:?} karena bobber sudah hilang",
                                inner.tick, action
                            ));
                            inner.enter(State::Cast, &mut dbg_logs);
                        } else {
                            dbg_logs.push(format!("t={} exec {:?} (bobber={bobber_now})", inner.tick, action));
                            match action {
                                PendingAction::ReelToWaitType => {
                                    inner.bite_tick = NEVER;
                                    inner.enter(State::WaitType, &mut dbg_logs);
                                }
                                PendingAction::AcceptToWaitCatch => {
                                    inner.enter(State::WaitCatch, &mut dbg_logs);
                                }
                                PendingAction::CancelToCast => {
                                    inner.bite_tick = NEVER;
                                    inner.canceled_bobber_id = bobber_id;
                                    inner.enter(State::Cast, &mut dbg_logs);
                                }
                            }
                        }
                    }
                    flush_dbg(dbg_logs);
                    if run_action {
                        match action {
                            PendingAction::ReelToWaitType | PendingAction::AcceptToWaitCatch => use_rod(bot),
                            PendingAction::CancelToCast => swap_hands(bot),
                        }
                    }
                }
                return;
            }

            let in_state = snap.tick - snap.state_enter_tick;
            let timeout_ticks = cfg_int("timeout_seconds", 5) * 20;
            let rod_swap = settings::get_bool(ID, "rod_swap_enabled");

            match snap.state {
                State::Cast => {
                    let cur_bobber = BOBBER_ID.load(Ordering::SeqCst);
                    if cur_bobber != 0 && cur_bobber != snap.canceled_bobber_id {
                        let want = if rod_swap {
                            snap.high_slot.unwrap_or(snap.home_slot)
                        } else {
                            snap.home_slot
                        };
                        if held_slot(bot) != want {
                            select_slot(bot, want);
                        }
                        set_state(State::WaitBite);
                        return;
                    }
                    if cur_bobber != 0 && cur_bobber == snap.canceled_bobber_id {
                        // Tunggu sebentar paket bobber remove pasca cancel (F) agar tidak salah lompat ke WaitBite.
                        if in_state < 10 {
                            return;
                        }
                        lock_state().canceled_bobber_id = 0;
                    }
                    if in_state < cfg_int("cast_delay_ticks", 0) {
                        return;
                    }

                    let rods = if rod_swap {
                        pick_rods(bot, &settings::get_str(ID, "rod_stat"))
                    } else {
                        None
                    };
                    let cast_slot = rods.map(|(lo, _)| lo).unwrap_or(snap.home_slot);
                    if !is_holding_rod(bot, cast_slot) {
                        if let Some(s) = find_any_rod_slot(bot) {
                            let mut dbg_logs = Vec::new();
                            {
                                let mut inner = lock_state();
                                inner.home_slot = s;
                                inner.enter(State::Cast, &mut dbg_logs);
                            }
                            select_slot(bot, s);
                            crate::log(format!("autofishsneak: otomatis pilih pancingan di slot {}", s + 1));
                            flush_dbg(dbg_logs);
                        } else if in_state % 100 == 0 {
                            dbg(format!("t={} tidak ada pancingan di hotbar (slot={})", snap.tick, cast_slot + 1));
                        }
                        return;
                    }
                    if try_luck(
                        bot,
                        snap.tick,
                        snap.last_luck_tick,
                        snap.luck_skip,
                        snap.luck_fails,
                        snap.luck_retry_tick,
                        snap.luck_missing_logged,
                    ) {
                        return;
                    }
                    if held_slot(bot) != cast_slot {
                        select_slot(bot, cast_slot);
                        set_state(State::Cast);
                        return;
                    }
                    dbg(format!("t={} CAST slot={} (rods={:?})", snap.tick, cast_slot + 1, rods));
                    let mut dbg_logs = Vec::new();
                    {
                        let mut inner = lock_state();
                        if let Some((_, hi)) = rods {
                            inner.high_slot = Some(hi);
                            inner.enter(State::SwapWait, &mut dbg_logs);
                        } else {
                            inner.high_slot = None;
                            inner.enter(State::WaitBite, &mut dbg_logs);
                        }
                    }
                    use_rod(bot);
                    flush_dbg(dbg_logs);
                }
                State::SwapWait => {
                    if in_state > 40 && !bobber_alive() {
                        dbg(format!("t={} SwapWait timeout (bobber tidak muncul)", snap.tick));
                        set_state(State::Cast);
                        return;
                    }
                    if bobber_alive() && in_state >= cfg_int("rod_swap_delay_ticks", 0) {
                        if let Some(hi) = snap.high_slot {
                            dbg(format!("t={} SwapWait -> pilih rod kuat slot {}", snap.tick, hi + 1));
                            select_slot(bot, hi);
                        }
                        set_state(State::WaitBite);
                    }
                }
                State::LuckUse => {
                    let Some(slot) = snap.luck_slot else {
                        set_state(State::Cast);
                        return;
                    };
                    if held_slot(bot) != slot {
                        select_slot(bot, slot);
                        set_state(State::LuckUse);
                        return;
                    }
                    // Tunggu beberapa tick agar server benar-benar sinkron slot sebelum klik kanan.
                    if in_state < LUCK_SYNC_TICKS {
                        return;
                    }
                    let mut dbg_logs = Vec::new();
                    {
                        let mut inner = lock_state();
                        inner.last_luck_tick = inner.tick;
                        inner.luck_slot = None;
                        inner.enter(State::LuckBack, &mut dbg_logs);
                    }
                    use_rod(bot);
                    flush_dbg(dbg_logs);
                    crate::log(format!("autofishsneak: klik kanan item luck (slot {})", slot + 1));
                }
                State::LuckBack => {
                    if in_state >= LUCK_BACK_TICKS {
                        set_state(State::Cast);
                    }
                }
                State::WaitBite => {
                    if in_state > 20 && !bobber_alive() {
                        dbg(format!("t={} WaitBite bobber hilang (in_state={})", snap.tick, in_state));
                        set_state(State::Cast);
                        return;
                    }
                    if in_state > cfg_int("bite_wait_max_seconds", 10) * 20 {
                        dbg(format!("t={} WaitBite timeout max (in_state={})", snap.tick, in_state));
                        let cur_bobber = BOBBER_ID.load(Ordering::SeqCst);
                        let mut dbg_logs = Vec::new();
                        {
                            let mut inner = lock_state();
                            inner.bite_tick = NEVER;
                            inner.canceled_bobber_id = cur_bobber;
                            inner.enter(State::Cast, &mut dbg_logs);
                        }
                        if cur_bobber != 0 {
                            use_rod(bot);
                        }
                        flush_dbg(dbg_logs);
                        return;
                    }
                    if settings::get_bool(ID, "luck_enabled")
                        && settings::get_bool(ID, "luck_while_waiting")
                        && snap.bite_tick < snap.state_enter_tick
                        && try_luck(bot, snap.tick, snap.last_luck_tick, snap.luck_skip, snap.luck_fails, snap.luck_retry_tick, snap.luck_missing_logged)
                    {
                        return;
                    }
                    if snap.bite_tick >= snap.state_enter_tick {
                        let min_d = cfg_int("action_delay_min_ticks", 0);
                        let max_d = cfg_int("action_delay_max_ticks", min_d);
                        schedule(PendingAction::ReelToWaitType, min_d, max_d);
                    }
                }
                State::WaitType => {
                    if in_state > 5 && !bobber_alive() {
                        dbg(format!("t={} WaitType bobber hilang (in_state={in_state}) -> Cast", snap.tick));
                        set_state(State::Cast);
                        return;
                    }
                    if snap.title_tick >= snap.state_enter_tick && is_fail_title(&snap.last_title) {
                        dbg(format!("t={} WaitType gagal/kabur ({:?}) -> Cast", snap.tick, snap.last_title));
                        let mut dbg_logs = Vec::new();
                        {
                            let mut inner = lock_state();
                            inner.bite_tick = NEVER;
                            inner.canceled_bobber_id = BOBBER_ID.load(Ordering::SeqCst);
                            inner.enter(State::Cast, &mut dbg_logs);
                        }
                        flush_dbg(dbg_logs);
                        return;
                    }
                    if in_state > timeout_ticks {
                        do_cancel(bot);
                        return;
                    }
                    if snap.title_tick >= snap.state_enter_tick {
                        let keep = selected_keep_types();
                        let skip: Vec<String> = FISH_TYPES
                            .iter()
                            .filter(|ft| !keep.iter().any(|k| k == *ft))
                            .map(|ft| (*ft).to_string())
                            .collect();
                        let min_d = cfg_int("action_delay_min_ticks", 0);
                        let max_d = cfg_int("action_delay_max_ticks", min_d);
                        if contains_any(&snap.last_title, &keep) {
                            schedule(PendingAction::AcceptToWaitCatch, min_d, max_d);
                        } else if contains_any(&snap.last_title, &skip) {
                            schedule(PendingAction::CancelToCast, min_d, max_d);
                        }
                    }
                }
                State::WaitCatch => {
                    if in_state > 5 && !bobber_alive() {
                        dbg(format!("t={} WaitCatch bobber hilang (in_state={in_state}) -> Cast", snap.tick));
                        set_state(State::Cast);
                        return;
                    }
                    if snap.title_tick >= snap.state_enter_tick && is_fail_title(&snap.last_title) {
                        dbg(format!("t={} WaitCatch gagal/kabur ({:?}) -> Cast", snap.tick, snap.last_title));
                        let mut dbg_logs = Vec::new();
                        {
                            let mut inner = lock_state();
                            inner.bite_tick = NEVER;
                            inner.canceled_bobber_id = BOBBER_ID.load(Ordering::SeqCst);
                            inner.enter(State::Cast, &mut dbg_logs);
                        }
                        flush_dbg(dbg_logs);
                        return;
                    }
                    if in_state > timeout_ticks {
                        do_cancel(bot);
                        return;
                    }
                    if snap.catch_tick >= snap.state_enter_tick {
                        set_state(State::Minigame);
                    }
                }
                State::Minigame => {
                    if in_state > cfg_int("minigame_max_seconds", 5) * 20 {
                        do_cancel(bot);
                        return;
                    }
                    let grace = cfg_int("catch_grace_ticks", 0);
                    let active = snap.tick - snap.catch_tick <= grace;
                    if !active {
                        let mut dbg_logs = Vec::new();
                        {
                            let mut inner = lock_state();
                            inner.sneak_down = false;
                            inner.click_cooldown = 0;
                            inner.bite_tick = NEVER;
                            inner.enter(State::Cast, &mut dbg_logs);
                        }
                        set_sneak(bot, false);
                        flush_dbg(dbg_logs);
                        return;
                    }
                    if snap.tick < snap.trap_until {
                        {
                            let mut inner = lock_state();
                            inner.sneak_down = false;
                            inner.sneak_phase_left = 0;
                            inner.click_cooldown = 0;
                        }
                        set_sneak(bot, false);
                        return;
                    }

                    let use_sneak = settings::get_bool(ID, "minigame_sneak");
                    let sneak_cmd = if use_sneak {
                        let mut down = snap.sneak_down;
                        let mut left = snap.sneak_phase_left - 1;
                        if left <= 0 {
                            down = !down;
                            let (lo, hi) = if down {
                                let min_t = cfg_int("sneak_down_min_ticks", 1);
                                (min_t, cfg_int("sneak_down_max_ticks", min_t))
                            } else {
                                let min_t = cfg_int("sneak_up_min_ticks", 1);
                                (min_t, cfg_int("sneak_up_max_ticks", min_t))
                            };
                            left = rand_range(lo, hi);
                        }
                        {
                            let mut inner = lock_state();
                            inner.sneak_down = down;
                            inner.sneak_phase_left = left;
                        }
                        Some(down)
                    } else if snap.sneak_down {
                        {
                            let mut inner = lock_state();
                            inner.sneak_down = false;
                            inner.sneak_phase_left = 0;
                        }
                        Some(false)
                    } else {
                        None
                    };

                    if let Some(down) = sneak_cmd {
                        set_sneak(bot, down);
                    }

                    if settings::get_bool(ID, "minigame_right_click") {
                        let mut cd = snap.click_cooldown - 1;
                        let do_click = if cd <= 0 {
                            cd = cfg_int("minigame_click_interval_ticks", 1);
                            true
                        } else {
                            false
                        };
                        {
                            let mut inner = lock_state();
                            inner.click_cooldown = cd;
                        }
                        if do_click {
                            use_rod(bot);
                        }
                    }
                }
            }
        }
        _ => {}
    }
}
