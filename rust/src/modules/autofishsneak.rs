// Modul Auto Fish Sneak (port dari autofish-sneak-26 / Fabric client-side):
// Memancing berbasis action bar & title minigame:
// - Deteksi gigitan lewat action bar ("right click now")
// - Filter tipe ikan lewat 1 setelan multi-select `keep_types` (yang dipilih = diambil, sisanya = cancel F)
// - Minigame tarik cepat: bisa pakai Sneak dan Klik Kanan sekaligus (+ hindari jebakan stop keduanya)
// - Trik 2 pancingan: lempar pakai pancingan stat terendah, lalu pindah ke stat tertinggi di hotbar
// - Item luck otomatis: pindah slot -> tunggu sinkron -> klik kanan -> cek MobEffect::Luck / timer

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use azalea::core::direction::Direction;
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
}

impl Inner {
    fn enter(&mut self, s: State) {
        let prev = self.state;
        self.state = s;
        self.state_enter_tick = self.tick;
        if s == State::Minigame {
            self.sneak_down = false;
            self.sneak_phase_left = 0;
            self.click_cooldown = 0;
        }
        if prev != s {
            dbg(format!(
                "t={} state {:?} -> {:?} (bobber={}, bite_t={}, title_t={}, catch_t={})",
                self.tick, prev, s, bobber_alive(), self.bite_tick, self.title_tick, self.catch_tick
            ));
        }
        if s == State::WaitBite
            && self.bite_tick > NEVER / 2
            && self.tick - self.bite_tick <= 100
            && self.bite_tick < self.state_enter_tick
        {
            dbg(format!(
                "t={} WARN masuk WaitBite tapi ada gigitan terbaru yang tertelan! bite_t={} < enter_t={}",
                self.tick, self.bite_tick, self.state_enter_tick
            ));
        }
    }

    fn reset_signals(&mut self) {
        self.pending = None;
        self.luck_slot = None;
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
});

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

fn is_fishing_rod(item: &ItemStack) -> bool {
    item.is_present() && super::monitor::item_name(item) == "fishing_rod"
}

fn is_holding_rod(bot: &Client, slot: usize) -> bool {
    super::monitor::handle_of(bot)
        .and_then(|h| h.slots())
        .and_then(|slots| slots.get(36 + slot).map(is_fishing_rod))
        .unwrap_or(false)
}

fn find_any_rod_slot(bot: &Client) -> Option<usize> {
    let slots = super::monitor::handle_of(bot)?.slots()?;
    (0..9usize).find(|&hb| slots.get(36 + hb).map(is_fishing_rod).unwrap_or(false))
}

fn held_slot(bot: &Client) -> usize {
    bot.selected_hotbar_slot().soft().unwrap_or(0).min(8) as usize
}

fn select_slot(bot: &Client, slot: usize) {
    if slot < 9 {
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
    let slots = super::monitor::handle_of(bot)?.slots()?;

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
    let slots = super::monitor::handle_of(bot)?.slots()?;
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

fn luck_needed(bot: &Client, inner: &mut Inner) -> bool {
    if inner.tick - inner.last_luck_tick < 40 {
        return false;
    }
    if settings::get_bool(ID, "luck_timer_mode") {
        let refresh = cfg_int("luck_refresh_seconds", 5);
        return inner.tick - inner.last_luck_tick >= refresh * 20;
    }
    let Some(dur) = luck_effect_duration_ticks(bot) else {
        return true;
    };
    inner.luck_fails = 0;
    if dur < 0 {
        // durasi -1 = permanen
        return false;
    }
    let min_rem = cfg_int("luck_min_remaining_seconds", 0);
    (dur as i64) < min_rem * 20
}

fn try_luck(bot: &Client, inner: &mut Inner) -> bool {
    if !settings::get_bool(ID, "luck_enabled") || inner.luck_skip || !luck_needed(bot, inner) {
        return false;
    }
    if inner.last_luck_tick > NEVER / 2 && inner.tick - inner.last_luck_tick < 200 {
        inner.luck_fails += 1;
        let summary = active_effects_summary(bot);
        if inner.luck_fails >= 3 {
            inner.luck_skip = true;
            crate::log(format!(
                "autofishsneak: efek luck tidak muncul setelah 3x dipakai (efek aktif: [{summary}]), fitur luck dimatikan"
            ));
            return false;
        }
        crate::log(format!(
            "autofishsneak: efek luck belum terdeteksi ({}/3, efek aktif: [{summary}])",
            inner.luck_fails
        ));
    }
    let words = split_words_lower(&settings::get_str(ID, "luck_item_words"));
    let Some((slot, label)) = find_luck_slot(bot, &words) else {
        inner.luck_skip = true;
        crate::log("autofishsneak: item luck tidak ditemukan di hotbar, fitur luck dimatikan");
        return false;
    };
    select_slot(bot, slot);
    inner.luck_slot = Some(slot);
    inner.enter(State::LuckUse);
    crate::log(format!(
        "autofishsneak: pindah ke slot {} ({label}) untuk pakai item luck",
        slot + 1
    ));
    true
}

fn schedule(inner: &mut Inner, action: PendingAction) {
    let min_d = cfg_int("action_delay_min_ticks", 0);
    let max_d = cfg_int("action_delay_max_ticks", min_d);
    let at = inner.tick + rand_range(min_d, max_d);
    inner.pending = Some((at, action));
    dbg(format!(
        "t={} schedule {:?} pada tick {} (state={:?})",
        inner.tick, action, at, inner.state
    ));
}

fn check_trap(inner: &mut Inner, s: &str) {
    let phrases = split_norm_list(&settings::get_str(ID, "trap_phrases"));
    if contains_any(s, &phrases) {
        let pause = cfg_int("trap_pause_ticks", 0);
        inner.trap_until = inner.tick + pause;
        dbg(format!("t={} TRAP terdeteksi ({:?}) -> stop sampai t={}", inner.tick, s, inner.trap_until));
    }
}

fn handle_action_bar(inner: &mut Inner, src: &str, text: &str) {
    let s = norm_str(text);
    let bite_text = norm_str(&settings::get_str(ID, "bite_text"));
    let catch_text = norm_str(&settings::get_str(ID, "catch_text"));
    let blank_ends = settings::get_bool(ID, "blank_ends_catch");
    let bite_hit = !bite_text.is_empty() && s.contains(&bite_text);
    let catch_hit = !catch_text.is_empty() && s.contains(&catch_text);
    if bite_hit {
        inner.bite_tick = inner.tick;
        dbg(format!(
            "t={} BITE [{src}] state={:?} bobber={} text={:?}",
            inner.tick, inner.state, bobber_alive(), s
        ));
    } else if s != inner.last_dbg_bar && !s.trim().is_empty() && inner.state != State::Minigame {
        dbg(format!(
            "t={} bar [{src}] state={:?} bobber={} text={:?}",
            inner.tick, inner.state, bobber_alive(), s
        ));
    }
    inner.last_dbg_bar = s.clone();
    if catch_hit {
        inner.catch_tick = inner.tick;
    } else if blank_ends && s.trim().is_empty() {
        inner.catch_tick = NEVER;
    }
}

pub fn on_packet(bot: &Client, packet: &ClientboundGamePacket) {
    match packet {
        ClientboundGamePacket::Login(p) => {
            MY_ENTITY_ID.store(p.player_id.0, Ordering::SeqCst);
            BOBBER_ID.store(0, Ordering::SeqCst);
            let mut inner = STATE.lock().unwrap();
            inner.reset_signals();
            inner.enter(State::Cast);
            return;
        }
        ClientboundGamePacket::StartConfiguration(_) | ClientboundGamePacket::Respawn(_) => {
            BOBBER_ID.store(0, Ordering::SeqCst);
            let mut inner = STATE.lock().unwrap();
            inner.reset_signals();
            inner.enter(State::Cast);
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
                if settings::enabled(ID) {
                    dbg(format!("bobber remove id={bid}"));
                }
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
            let mut inner = STATE.lock().unwrap();
            inner.last_title = s.clone();
            inner.title_tick = inner.tick;
            if !s.trim().is_empty() {
                dbg(format!("t={} title state={:?} text={:?}", inner.tick, inner.state, s));
            }
            check_trap(&mut inner, &s);
        }
        ClientboundGamePacket::SetSubtitleText(p) => {
            let s = norm_str(&p.text.to_string());
            let mut inner = STATE.lock().unwrap();
            check_trap(&mut inner, &s);
        }
        ClientboundGamePacket::SetActionBarText(p) => {
            let text = p.text.to_string();
            let mut inner = STATE.lock().unwrap();
            handle_action_bar(&mut inner, "ActionBar", &text);
        }
        ClientboundGamePacket::SystemChat(p) if p.overlay => {
            let text = p.content.to_string();
            let mut inner = STATE.lock().unwrap();
            handle_action_bar(&mut inner, "Overlay", &text);
        }
        _ => {}
    }
}

fn do_cancel(bot: &Client, inner: &mut Inner) {
    dbg(format!(
        "t={} do_cancel dari {:?} (in_state={})",
        inner.tick,
        inner.state,
        inner.tick - inner.state_enter_tick
    ));
    inner.sneak_down = false;
    inner.click_cooldown = 0;
    set_sneak(bot, false);
    swap_hands(bot);
    inner.enter(State::Cast);
}

pub async fn on_event(bot: &Client, event: &Event) {
    match event {
        Event::Login | Event::Spawn => {
            if let Ok(id) = bot.minecraft_id() {
                MY_ENTITY_ID.store(id.0, Ordering::SeqCst);
            }
            BOBBER_ID.store(0, Ordering::SeqCst);
            let mut inner = STATE.lock().unwrap();
            inner.reset_signals();
            inner.enter(State::Cast);
            BUSY.store(false, Ordering::SeqCst);
        }
        Event::Tick => {
            let enabled = settings::enabled(ID);
            let mut inner = STATE.lock().unwrap();
            inner.tick += 1;

            if enabled && !inner.was_enabled {
                inner.was_enabled = true;
                inner.pending = None;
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
                inner.home_slot = detected;
                inner.high_slot = None;
                inner.luck_slot = None;
                inner.luck_skip = false;
                inner.luck_fails = 0;
                inner.last_luck_tick = NEVER;
                inner.last_pause_reason = "";
                inner.enter(State::Cast);
                crate::log(format!("autofishsneak: ON (home slot {})", detected + 1));
            } else if !enabled && inner.was_enabled {
                inner.was_enabled = false;
                inner.pending = None;
                inner.luck_slot = None;
                inner.sneak_down = false;
                let home = inner.home_slot;
                drop(inner);
                set_sneak(bot, false);
                if home < 9 {
                    select_slot(bot, home);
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
                if inner.last_pause_reason != pause_reason {
                    inner.last_pause_reason = pause_reason;
                    dbg(format!("t={} PAUSE karena {pause_reason} (state={:?})", inner.tick, inner.state));
                }
                if inner.sneak_down {
                    inner.sneak_down = false;
                    drop(inner);
                    set_sneak(bot, false);
                }
                BUSY.store(false, Ordering::SeqCst);
                return;
            }
            if !inner.last_pause_reason.is_empty() {
                dbg(format!("t={} RESUME dari {} (state={:?})", inner.tick, inner.last_pause_reason, inner.state));
                inner.last_pause_reason = "";
            }

            BUSY.store(
                matches!(
                    inner.state,
                    State::SwapWait
                        | State::LuckUse
                        | State::LuckBack
                        | State::WaitType
                        | State::WaitCatch
                        | State::Minigame
                ) || inner.pending.is_some(),
                Ordering::SeqCst,
            );

            // Jalankan aksi terjadwal (dengan jeda acak min..max tick)
            if let Some((at, action)) = inner.pending {
                if inner.tick >= at {
                    inner.pending = None;
                    dbg(format!("t={} exec {:?} (bobber={})", inner.tick, action, bobber_alive()));
                    match action {
                        PendingAction::ReelToWaitType => {
                            use_rod(bot);
                            inner.enter(State::WaitType);
                        }
                        PendingAction::AcceptToWaitCatch => {
                            use_rod(bot);
                            inner.enter(State::WaitCatch);
                        }
                        PendingAction::CancelToCast => {
                            swap_hands(bot);
                            inner.enter(State::Cast);
                        }
                    }
                }
                return;
            }

            let in_state = inner.tick - inner.state_enter_tick;
            let timeout_ticks = cfg_int("timeout_seconds", 5) * 20;
            let rod_swap = settings::get_bool(ID, "rod_swap_enabled");

            match inner.state {
                State::Cast => {
                    if bobber_alive() {
                        let want = if rod_swap {
                            inner.high_slot.unwrap_or(inner.home_slot)
                        } else {
                            inner.home_slot
                        };
                        if held_slot(bot) != want {
                            select_slot(bot, want);
                        }
                        inner.enter(State::WaitBite);
                        return;
                    }
                    if in_state < cfg_int("cast_delay_ticks", 0) {
                        return;
                    }
                    if try_luck(bot, &mut inner) {
                        return;
                    }

                    let rods = if rod_swap {
                        pick_rods(bot, &settings::get_str(ID, "rod_stat"))
                    } else {
                        None
                    };
                    let cast_slot = rods.map(|(lo, _)| lo).unwrap_or(inner.home_slot);
                    if held_slot(bot) != cast_slot {
                        select_slot(bot, cast_slot);
                        inner.enter(State::Cast);
                        return;
                    }
                    if !is_holding_rod(bot, cast_slot) {
                        if let Some(s) = find_any_rod_slot(bot) {
                            inner.home_slot = s;
                            select_slot(bot, s);
                            crate::log(format!("autofishsneak: otomatis pilih pancingan di slot {}", s + 1));
                            inner.enter(State::Cast);
                        } else if in_state % 100 == 0 {
                            dbg(format!("t={} tidak ada pancingan di hotbar (slot={})", inner.tick, cast_slot + 1));
                        }
                        return;
                    }
                    dbg(format!("t={} CAST slot={} (rods={:?})", inner.tick, cast_slot + 1, rods));
                    use_rod(bot);
                    if let Some((_, hi)) = rods {
                        inner.high_slot = Some(hi);
                        inner.enter(State::SwapWait);
                    } else {
                        inner.high_slot = None;
                        inner.enter(State::WaitBite);
                    }
                }
                State::SwapWait => {
                    if in_state > 40 && !bobber_alive() {
                        dbg(format!("t={} SwapWait timeout (bobber tidak muncul)", inner.tick));
                        inner.enter(State::Cast);
                        return;
                    }
                    if bobber_alive() && in_state >= cfg_int("rod_swap_delay_ticks", 0) {
                        if let Some(hi) = inner.high_slot {
                            dbg(format!("t={} SwapWait -> pilih rod kuat slot {}", inner.tick, hi + 1));
                            select_slot(bot, hi);
                        }
                        inner.enter(State::WaitBite);
                    }
                }
                State::LuckUse => {
                    let Some(slot) = inner.luck_slot else {
                        inner.enter(State::Cast);
                        return;
                    };
                    if held_slot(bot) != slot {
                        select_slot(bot, slot);
                        inner.enter(State::LuckUse);
                        return;
                    }
                    // Tunggu beberapa tick agar server benar-benar sinkron slot sebelum klik kanan.
                    if in_state < LUCK_SYNC_TICKS {
                        return;
                    }
                    use_rod(bot);
                    inner.last_luck_tick = inner.tick;
                    inner.luck_slot = None;
                    inner.enter(State::LuckBack);
                    crate::log(format!("autofishsneak: klik kanan item luck (slot {})", slot + 1));
                }
                State::LuckBack => {
                    if in_state >= LUCK_BACK_TICKS {
                        inner.enter(State::Cast);
                    }
                }
                State::WaitBite => {
                    if in_state > 20 && !bobber_alive() {
                        dbg(format!("t={} WaitBite bobber hilang (in_state={})", inner.tick, in_state));
                        inner.enter(State::Cast);
                        return;
                    }
                    if in_state > cfg_int("bite_wait_max_seconds", 10) * 20 {
                        dbg(format!("t={} WaitBite timeout max (in_state={})", inner.tick, in_state));
                        if bobber_alive() {
                            use_rod(bot);
                        }
                        inner.enter(State::Cast);
                        return;
                    }
                    if settings::get_bool(ID, "luck_enabled")
                        && settings::get_bool(ID, "luck_while_waiting")
                        && inner.bite_tick < inner.state_enter_tick
                        && try_luck(bot, &mut inner)
                    {
                        return;
                    }
                    if inner.bite_tick >= inner.state_enter_tick {
                        schedule(&mut inner, PendingAction::ReelToWaitType);
                    }
                }
                State::WaitType => {
                    if in_state > timeout_ticks {
                        do_cancel(bot, &mut inner);
                        return;
                    }
                    if inner.title_tick >= inner.state_enter_tick {
                        let t = inner.last_title.clone();
                        let keep = selected_keep_types();
                        let skip: Vec<String> = FISH_TYPES
                            .iter()
                            .filter(|ft| !keep.iter().any(|k| k == *ft))
                            .map(|ft| (*ft).to_string())
                            .collect();
                        if contains_any(&t, &keep) {
                            schedule(&mut inner, PendingAction::AcceptToWaitCatch);
                        } else if contains_any(&t, &skip) {
                            schedule(&mut inner, PendingAction::CancelToCast);
                        }
                    }
                }
                State::WaitCatch => {
                    if in_state > timeout_ticks {
                        do_cancel(bot, &mut inner);
                        return;
                    }
                    if inner.catch_tick >= inner.state_enter_tick {
                        inner.enter(State::Minigame);
                    }
                }
                State::Minigame => {
                    if in_state > cfg_int("minigame_max_seconds", 5) * 20 {
                        do_cancel(bot, &mut inner);
                        return;
                    }
                    let grace = cfg_int("catch_grace_ticks", 0);
                    let active = inner.tick - inner.catch_tick <= grace;
                    if !active {
                        inner.sneak_down = false;
                        inner.click_cooldown = 0;
                        set_sneak(bot, false);
                        inner.enter(State::Cast);
                        return;
                    }
                    if inner.tick < inner.trap_until {
                        inner.sneak_down = false;
                        inner.sneak_phase_left = 0;
                        inner.click_cooldown = 0;
                        set_sneak(bot, false);
                        return;
                    }

                    let use_sneak = settings::get_bool(ID, "minigame_sneak");
                    if use_sneak {
                        inner.sneak_phase_left -= 1;
                        if inner.sneak_phase_left <= 0 {
                            inner.sneak_down = !inner.sneak_down;
                            let (lo, hi) = if inner.sneak_down {
                                let min_t = cfg_int("sneak_down_min_ticks", 1);
                                (min_t, cfg_int("sneak_down_max_ticks", min_t))
                            } else {
                                let min_t = cfg_int("sneak_up_min_ticks", 1);
                                (min_t, cfg_int("sneak_up_max_ticks", min_t))
                            };
                            inner.sneak_phase_left = rand_range(lo, hi);
                        }
                        let down = inner.sneak_down;
                        set_sneak(bot, down);
                    } else if inner.sneak_down {
                        inner.sneak_down = false;
                        inner.sneak_phase_left = 0;
                        set_sneak(bot, false);
                    }

                    if settings::get_bool(ID, "minigame_right_click") {
                        inner.click_cooldown -= 1;
                        if inner.click_cooldown <= 0 {
                            use_rod(bot);
                            inner.click_cooldown = cfg_int("minigame_click_interval_ticks", 1);
                        }
                    }
                }
            }
        }
        _ => {}
    }
}
