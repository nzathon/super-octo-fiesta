// Modul Shop Scanner: memindai menu & sub-menu shop per server berbasis sinkronisasi paket server
// (OpenScreen / ContainerSetContent / ContainerSetSlot), menyimpan daftar item & harga per unit
// secara bertahap (incremental save) ke Storage per host:port, mendukung scan 1 kategori maupun
// penjelajahan penuh, pencarian instan, & buka halaman item lewat tab WebView "Shop".

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use azalea::entity::inventory::Inventory;
use azalea::prelude::*;
use azalea::protocol::packets::game::ClientboundGamePacket;
use azalea_inventory::ItemStack;
use regex::Regex;
use serde_json::{json, Value};

use super::monitor::{
    extra_of, handle_of, item_name, now_epoch_ms, plain_of_spans, refresh_monitor_view,
    title_case_words,
};
use super::{Def, Setting};
use crate::{settings, storage};

const ID: &str = "shopscanner";
const PLAYER_MENU_LEN: usize = 46;
const MAX_SCAN_DEPTH: usize = 3;

static SCANNING: AtomicBool = AtomicBool::new(false);
static OPENING_TARGET: AtomicBool = AtomicBool::new(false);
static SCAN_GEN: AtomicU64 = AtomicU64::new(0);
static PROGRESS: Mutex<Option<ScanProgress>> = Mutex::new(None);
static MENU_PKT: Mutex<Option<MenuPacketState>> = Mutex::new(None);
static LAST_CLICK_AT: Mutex<Option<Instant>> = Mutex::new(None);

pub fn is_busy() -> bool {
    SCANNING.load(Ordering::SeqCst) || OPENING_TARGET.load(Ordering::SeqCst)
}

#[derive(Clone, Debug)]
struct MenuPacketState {
    seq: u64,
    open_seq: u64,
    content_seq: u64,
    last_packet_at: Instant,
    last_slot_at: Option<Instant>,
    last_close_at: Option<Instant>,
}

impl Default for MenuPacketState {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            seq: 0,
            open_seq: 0,
            content_seq: 0,
            last_packet_at: now,
            last_slot_at: None,
            last_close_at: None,
        }
    }
}

fn pkt_snapshot() -> MenuPacketState {
    let mut g = MENU_PKT.lock().unwrap();
    g.get_or_insert_with(MenuPacketState::default).clone()
}

pub fn on_packet(packet: &ClientboundGamePacket) {
    let now = Instant::now();
    match packet {
        ClientboundGamePacket::OpenScreen(p) => {
            let mut g = MENU_PKT.lock().unwrap();
            let st = g.get_or_insert_with(MenuPacketState::default);
            st.seq = st.seq.wrapping_add(1);
            st.open_seq = st.open_seq.wrapping_add(1);
            st.last_packet_at = now;
            st.last_slot_at = None;
            st.last_close_at = None;
        }
        ClientboundGamePacket::ContainerSetContent(p) if p.container_id != 0 => {
            let mut g = MENU_PKT.lock().unwrap();
            let st = g.get_or_insert_with(MenuPacketState::default);
            st.seq = st.seq.wrapping_add(1);
            st.content_seq = st.content_seq.wrapping_add(1);
            st.last_packet_at = now;
            st.last_slot_at = None;
            st.last_close_at = None;
        }
        ClientboundGamePacket::ContainerSetSlot(p) if p.container_id > 0 => {
            let mut g = MENU_PKT.lock().unwrap();
            let st = g.get_or_insert_with(MenuPacketState::default);
            st.seq = st.seq.wrapping_add(1);
            st.last_packet_at = now;
            st.last_slot_at = Some(now);
            st.last_close_at = None;
        }
        ClientboundGamePacket::ContainerClose(_) => {
            let mut g = MENU_PKT.lock().unwrap();
            let st = g.get_or_insert_with(MenuPacketState::default);
            st.seq = st.seq.wrapping_add(1);
            st.last_packet_at = now;
            st.last_close_at = Some(now);
        }
        _ => {}
    }
}

#[derive(Clone, Default)]
struct ScanProgress {
    running: bool,
    phase: String,
    category: String,
    page: usize,
    cat_index: usize,
    cat_total: usize,
    found_count: usize,
    error: String,
}

impl ScanProgress {
    fn to_json(&self) -> Value {
        json!({
            "running": self.running,
            "phase": self.phase,
            "category": self.category,
            "page": self.page,
            "cat_index": self.cat_index,
            "cat_total": self.cat_total,
            "found_count": self.found_count,
            "error": self.error,
        })
    }
}

#[derive(Clone)]
struct ShopConfig {
    open_cmd: String,
    back_slot: i64,
    next_slot: i64,
    prev_slot: i64,
    nav_ref_len: usize,
    adaptive_nav: bool,
    category_slots: Vec<usize>,
    exclude_slots: Vec<usize>,
    click_delay_ms: u64,
    open_delay_ms: u64,
    max_pages: usize,
    skip_glass: bool,
}

impl Default for ShopConfig {
    fn default() -> Self {
        Self {
            open_cmd: "/shop".to_string(),
            back_slot: 49,
            next_slot: 53,
            prev_slot: 45,
            nav_ref_len: 54,
            adaptive_nav: true,
            category_slots: Vec::new(),
            exclude_slots: Vec::new(),
            click_delay_ms: 700,
            open_delay_ms: 1200,
            max_pages: 30,
            skip_glass: true,
        }
    }
}

fn normalize_ref_len(len: usize) -> usize {
    if (9..=54).contains(&len) && len % 9 == 0 {
        len
    } else {
        54
    }
}

#[derive(Clone)]
struct TopSlot {
    slot: usize,
    id: String,
    count: i64,
    label: String,
    lore_lines: Vec<String>,
    ench_texts: Vec<String>,
    enchanted: bool,
    hash: Option<String>,
    pot: Option<String>,
    price_hint: String,
    buy_price: Option<f64>,
    sell_price: Option<f64>,
}

#[derive(Clone)]
struct TopMenu {
    title: String,
    top_len: usize,
    slots: Vec<Option<TopSlot>>,
    content_fp: String,
    full_fp: String,
}

pub fn def() -> Def {
    Def {
        id: ID,
        title: "Shop Scanner",
        desc: "Memindai isi shop & sub-halaman per server (slot Back, Right/Next, Exclude), mencari item & harga di tab Shop, serta membuka halaman item langsung.",
        enabled: true,
        settings: vec![
            Setting {
                key: "default_open_cmd",
                label: "Perintah buka shop bawaan (untuk server baru)",
                kind: "text",
                default: json!("/shop"),
            },
            Setting {
                key: "default_click_delay_ms",
                label: "Jeda klik scan bawaan (ms, min 250)",
                kind: "number",
                default: json!(700),
            },
        ],
    }
}

fn server_key() -> String {
    let h = settings::host();
    if h.is_empty() {
        return String::new();
    }
    format!("{}:{}", h, settings::port())
}

fn format_slot_list(slots: &[usize]) -> String {
    slots
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn parse_slot_list(v: &Value) -> Vec<usize> {
    let mut out = Vec::new();
    match v {
        Value::Array(arr) => {
            for item in arr {
                if let Some(n) = item.as_u64() {
                    let s = n as usize;
                    if s < 54 && !out.contains(&s) {
                        out.push(s);
                    }
                }
            }
        }
        Value::String(s) => {
            for part in s.split(|c: char| c == ',' || c.is_whitespace()) {
                let t = part.trim();
                if t.is_empty() {
                    continue;
                }
                if let Ok(n) = t.parse::<usize>() {
                    if n < 54 && !out.contains(&n) {
                        out.push(n);
                    }
                }
            }
        }
        _ => {}
    }
    out
}

fn default_config_from_module_settings() -> ShopConfig {
    let mut cfg = ShopConfig::default();
    let cmd = settings::get_str(ID, "default_open_cmd").trim().to_string();
    if !cmd.is_empty() {
        cfg.open_cmd = cmd;
    }
    let delay = settings::get_f64(ID, "default_click_delay_ms");
    if delay >= 250.0 {
        cfg.click_delay_ms = (delay as u64).clamp(250, 5000);
    }
    cfg
}

fn config_to_json(c: &ShopConfig) -> Value {
    json!({
        "open_cmd": c.open_cmd,
        "back_slot": c.back_slot,
        "next_slot": c.next_slot,
        "prev_slot": c.prev_slot,
        "nav_ref_len": normalize_ref_len(c.nav_ref_len),
        "adaptive_nav": c.adaptive_nav,
        "category_slots": format_slot_list(&c.category_slots),
        "exclude_slots": format_slot_list(&c.exclude_slots),
        "click_delay_ms": c.click_delay_ms,
        "open_delay_ms": c.open_delay_ms,
        "max_pages": c.max_pages,
        "skip_glass": c.skip_glass,
    })
}

fn parse_i64_field(v: &Value, key: &str, fallback: i64) -> i64 {
    match &v[key] {
        Value::Number(n) => n.as_i64().unwrap_or(fallback),
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(fallback),
        _ => fallback,
    }
}

fn parse_u64_field(v: &Value, key: &str, fallback: u64) -> u64 {
    match &v[key] {
        Value::Number(n) => n.as_u64().unwrap_or(fallback),
        Value::String(s) => s.trim().parse::<u64>().unwrap_or(fallback),
        _ => fallback,
    }
}

fn parse_config(v: &Value, base: &ShopConfig) -> ShopConfig {
    if !v.is_object() {
        return base.clone();
    }
    let open_cmd = if v["open_cmd"].is_string() {
        v["open_cmd"].as_str().unwrap_or("").trim().to_string()
    } else {
        base.open_cmd.clone()
    };
    let back_slot = parse_i64_field(v, "back_slot", base.back_slot).clamp(-1, 53);
    let next_slot = parse_i64_field(v, "next_slot", base.next_slot).clamp(-1, 53);
    let prev_slot = parse_i64_field(v, "prev_slot", base.prev_slot).clamp(-1, 53);
    let adaptive_nav = v["adaptive_nav"].as_bool().unwrap_or(base.adaptive_nav);
    let mut nav_ref_len = if !v["nav_ref_len"].is_null() {
        normalize_ref_len(parse_u64_field(v, "nav_ref_len", base.nav_ref_len as u64) as usize)
    } else {
        normalize_ref_len(base.nav_ref_len)
    };
    let max_nav = [back_slot, next_slot, prev_slot]
        .into_iter()
        .filter(|&s| s >= 0)
        .max()
        .unwrap_or(-1);
    if max_nav >= nav_ref_len as i64 {
        nav_ref_len = normalize_ref_len(((max_nav as usize / 9) + 1) * 9);
    }
    let category_slots = if !v["category_slots"].is_null() {
        parse_slot_list(&v["category_slots"])
    } else {
        base.category_slots.clone()
    };
    let exclude_slots = if !v["exclude_slots"].is_null() {
        parse_slot_list(&v["exclude_slots"])
    } else {
        base.exclude_slots.clone()
    };
    let click_delay_ms =
        parse_u64_field(v, "click_delay_ms", base.click_delay_ms).clamp(250, 5000);
    let open_delay_ms = parse_u64_field(v, "open_delay_ms", base.open_delay_ms).clamp(400, 8000);
    let max_pages = (parse_u64_field(v, "max_pages", base.max_pages as u64) as usize).clamp(1, 80);
    let skip_glass = v["skip_glass"].as_bool().unwrap_or(base.skip_glass);

    ShopConfig {
        open_cmd,
        back_slot,
        next_slot,
        prev_slot,
        nav_ref_len,
        adaptive_nav,
        category_slots,
        exclude_slots,
        click_delay_ms,
        open_delay_ms,
        max_pages,
        skip_glass,
    }
}

fn ensure_server_entry() {
    let k = server_key();
    if k.is_empty() {
        return;
    }
    let mut root = storage::get(ID);
    let mut changed = false;
    if !root["servers"].is_object() {
        root["servers"] = json!({});
        changed = true;
    }
    let def_cfg = default_config_from_module_settings();
    if !root["servers"][&k].is_object() {
        root["servers"][&k] = json!({
            "config": config_to_json(&def_cfg),
            "items": [],
            "last_scan_ms": 0,
            "categories_count": 0,
        });
        changed = true;
    } else {
        if !root["servers"][&k]["config"].is_object() {
            root["servers"][&k]["config"] = config_to_json(&def_cfg);
            changed = true;
        } else {
            let parsed = parse_config(&root["servers"][&k]["config"], &def_cfg);
            let normalized = config_to_json(&parsed);
            if root["servers"][&k]["config"] != normalized {
                root["servers"][&k]["config"] = normalized;
                changed = true;
            }
        }
        if !root["servers"][&k]["items"].is_array() {
            root["servers"][&k]["items"] = json!([]);
            changed = true;
        }
    }
    if changed {
        storage::save(ID, root);
    }
}

fn current_config() -> ShopConfig {
    let k = server_key();
    let def_cfg = default_config_from_module_settings();
    if k.is_empty() {
        return def_cfg;
    }
    let root = storage::get(ID);
    parse_config(&root["servers"][&k]["config"], &def_cfg)
}

fn update_config_from_json(v: &Value) -> ShopConfig {
    ensure_server_entry();
    let k = server_key();
    let base = current_config();
    let next = parse_config(v, &base);
    if !k.is_empty() {
        let mut root = storage::get(ID);
        root["servers"][&k]["config"] = config_to_json(&next);
        storage::save(ID, root);
    }
    next
}

fn emit_data() {
    ensure_server_entry();
    let k = server_key();
    let root = storage::get(ID);
    let srv = &root["servers"][&k];
    let cfg = config_to_json(&current_config());
    let items = if srv["items"].is_array() {
        srv["items"].clone()
    } else {
        json!([])
    };
    let last_scan_ms = srv["last_scan_ms"].as_u64().unwrap_or(0);
    let categories_count = srv["categories_count"].as_u64().unwrap_or(0);
    crate::web_emit(
        ID,
        "data",
        false,
        json!({
            "type": "data",
            "server": k,
            "config": cfg,
            "items": items,
            "last_scan_ms": last_scan_ms,
            "categories_count": categories_count,
        }),
    );
}

fn set_progress(p: ScanProgress) {
    {
        let mut g = PROGRESS.lock().unwrap();
        *g = Some(p.clone());
    }
    crate::web_emit(
        ID,
        "progress",
        false,
        json!({
            "type": "progress",
            "server": server_key(),
            "scan": p.to_json(),
        }),
    );
}

fn emit_progress() {
    let p = PROGRESS
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(|| ScanProgress {
            running: SCANNING.load(Ordering::SeqCst),
            ..Default::default()
        });
    crate::web_emit(
        ID,
        "progress",
        false,
        json!({
            "type": "progress",
            "server": server_key(),
            "scan": p.to_json(),
        }),
    );
}

fn is_glass_or_filler(id: &str, label: &str, skip_glass: bool) -> bool {
    if !skip_glass {
        return false;
    }
    if id.ends_with("_stained_glass_pane") || id == "glass_pane" {
        return true;
    }
    if label.trim().is_empty()
        && (id.ends_with("_stained_glass")
            || id == "glass"
            || id == "gray_carpet"
            || id == "black_carpet"
            || id == "white_carpet")
    {
        return true;
    }
    false
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NavRole {
    Back,
    Next,
    Prev,
}

#[derive(Clone, Default)]
struct ResolvedNav {
    back_slot: Option<usize>,
    next_slot: Option<usize>,
    prev_slot: Option<usize>,
    excluded_slots: HashSet<usize>,
}

fn adapt_slot(raw: usize, top_len: usize, cfg: &ShopConfig) -> Option<usize> {
    if top_len == 0 || raw >= 54 {
        return None;
    }
    if !cfg.adaptive_nav || top_len % 9 != 0 {
        return (raw < top_len).then_some(raw);
    }
    let base_ref = normalize_ref_len(cfg.nav_ref_len);
    let eff_ref = if raw >= base_ref {
        normalize_ref_len(((raw / 9) + 1) * 9)
    } else {
        base_ref
    };
    let bottom_start = eff_ref.saturating_sub(9);
    if raw >= bottom_start && raw < eff_ref {
        Some((top_len - 9) + (raw % 9))
    } else {
        (raw < top_len).then_some(raw)
    }
}

fn is_shop_priced_slot(s: &TopSlot) -> bool {
    s.buy_price.is_some() || s.sell_price.is_some()
}

fn has_word(haystack: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    haystack
        .split(|c: char| !c.is_alphanumeric())
        .any(|tok| tok == word)
}

fn is_close_button(s: &TopSlot) -> bool {
    if is_shop_priced_slot(s) {
        return false;
    }
    let lbl = s.label.trim().to_ascii_lowercase();
    has_word(&lbl, "close")
        || has_word(&lbl, "tutup")
        || has_word(&lbl, "exit")
        || has_word(&lbl, "keluar")
        || lbl.contains("close menu")
        || lbl.contains("tutup menu")
}

fn is_non_nav_utility(s: &TopSlot) -> bool {
    if is_shop_priced_slot(s) {
        return true;
    }
    let lbl = s.label.trim().to_ascii_lowercase();
    let lore = s.lore_lines.join(" ").to_ascii_lowercase();
    let utility_words = [
        "balance", "saldo", "uang", "money", "coin", "sell all", "jual semua",
        "search", "cari", "filter", "sort", "urut", "help", "bantuan", "info",
        "cart", "keranjang", "history", "riwayat", "profile", "profil",
    ];
    utility_words.iter().any(|w| lbl.contains(w) || lore.contains(w))
}

fn detect_nav_role_raw(s: &TopSlot) -> Option<NavRole> {
    if is_shop_priced_slot(s) {
        return None;
    }
    let lbl = s.label.trim().to_ascii_lowercase();
    let lore = s.lore_lines.join(" ").to_ascii_lowercase();

    let back_match = has_word(&lbl, "back")
        || has_word(&lbl, "kembali")
        || has_word(&lbl, "balik")
        || has_word(&lbl, "goback")
        || lbl.contains("go back")
        || lbl.contains("main menu")
        || lbl.contains("menu utama")
        || lbl.contains("return to")
        || lbl == "return"
        || lore.contains("click to go back")
        || lore.contains("return to main")
        || lore.contains("kembali ke menu");
    if back_match {
        return Some(NavRole::Back);
    }

    let next_match = has_word(&lbl, "next")
        || has_word(&lbl, "berikutnya")
        || has_word(&lbl, "selanjutnya")
        || has_word(&lbl, "lanjut")
        || has_word(&lbl, "right")
        || has_word(&lbl, "kanan")
        || has_word(&lbl, "forward")
        || lbl == ">"
        || lbl.starts_with("> ")
        || lbl.ends_with(" >")
        || lbl.contains(" > ")
        || lbl.contains("next page")
        || lbl.contains("halaman berikutnya")
        || lbl.contains("halaman selanjutnya")
        || lbl.contains(">>")
        || lbl.contains("->")
        || lbl.contains('→')
        || lbl.contains('▶')
        || lbl.contains('»')
        || lore.contains("next page")
        || lore.contains("halaman berikutnya")
        || lore.contains("halaman selanjutnya")
        || lore.contains("click for next")
        || lore.contains("go to page");
    if next_match {
        return Some(NavRole::Next);
    }

    let prev_match = has_word(&lbl, "prev")
        || has_word(&lbl, "previous")
        || has_word(&lbl, "sebelumnya")
        || has_word(&lbl, "left")
        || has_word(&lbl, "kiri")
        || has_word(&lbl, "backward")
        || lbl == "<"
        || lbl.starts_with("< ")
        || lbl.ends_with(" <")
        || lbl.contains(" < ")
        || lbl.contains("prev page")
        || lbl.contains("previous page")
        || lbl.contains("halaman sebelumnya")
        || lbl.contains("<<")
        || lbl.contains("<-")
        || lbl.contains('←')
        || lbl.contains('◀')
        || lbl.contains('«')
        || lore.contains("previous page")
        || lore.contains("prev page")
        || lore.contains("halaman sebelumnya");
    if prev_match {
        return Some(NavRole::Prev);
    }

    // Heuristik item Arrow di baris bawah ketika label/glyph dibersihkan clean()
    let is_arrow_item = matches!(s.id.as_str(), "arrow" | "spectral_arrow" | "tipped_arrow");
    if is_arrow_item && (lbl.contains("page") || lbl.contains("hal")) {
        let col = s.slot % 9;
        if col >= 5 {
            return Some(NavRole::Next);
        }
        if col <= 3 {
            return Some(NavRole::Prev);
        }
    }

    None
}

fn is_inactive_nav_slot(s: &TopSlot) -> bool {
    let id_low = s.id.to_ascii_lowercase();
    let lbl_trim = s.label.trim();
    let lbl_low = lbl_trim.to_ascii_lowercase();
    let lore_low = s.lore_lines.join(" ").to_ascii_lowercase();

    if id_low.ends_with("_stained_glass_pane") || id_low == "glass_pane" {
        let has_meaningful_char = lbl_trim.chars().any(|c| {
            c.is_alphanumeric()
                || matches!(c, '>' | '<' | '→' | '←' | '▶' | '◀' | '»' | '«')
        });
        if !has_meaningful_char {
            return true;
        }
        if detect_nav_role_raw(s).is_none() && !is_close_button(s) {
            return true;
        }
    }

    let inactive_phrases = [
        "no next page",
        "no previous page",
        "no prev page",
        "no more pages",
        "already on the last page",
        "already on the first page",
        "you are on the last page",
        "you are on the first page",
        "cannot go further",
        "tidak ada halaman berikutnya",
        "tidak ada halaman sebelumnya",
        "sudah halaman terakhir",
        "sudah halaman pertama",
        "halaman mentok",
    ];
    if inactive_phrases
        .iter()
        .any(|p| lbl_low.contains(p) || lore_low.contains(p))
    {
        return true;
    }

    matches!(
        lbl_low.as_str(),
        "last page" | "first page" | "no next" | "no prev" | "disabled" | "unavailable" | "mentok"
    )
}

fn detect_nav_role(s: &TopSlot) -> Option<NavRole> {
    if is_inactive_nav_slot(s) {
        return None;
    }
    detect_nav_role_raw(s)
}

fn is_valid_role_candidate(s: &TopSlot, role: NavRole, top_len: usize, cfg: &ShopConfig) -> bool {
    if is_shop_priced_slot(s) || is_inactive_nav_slot(s) || is_close_button(s) {
        return false;
    }
    let detected = detect_nav_role(s);
    if let Some(other) = detected {
        if other != role {
            return false;
        }
    }
    if is_glass_or_filler(&s.id, &s.label, cfg.skip_glass) && detected != Some(role) {
        return false;
    }
    if top_len == 9 && !s.price_hint.is_empty() && detected != Some(role) {
        return false;
    }
    true
}

fn find_role_in_range(
    menu: &TopMenu,
    start: usize,
    end: usize,
    role: NavRole,
) -> Option<usize> {
    let hi = end.min(menu.top_len);
    for i in start..hi {
        if let Some(Some(s)) = menu.slots.get(i) {
            if detect_nav_role(s) == Some(role) {
                return Some(i);
            }
        }
    }
    None
}

fn find_bottom_arrow_role(menu: &TopMenu, bottom_start: usize, role: NavRole) -> Option<usize> {
    // Fallback khusus jika label tombol arrow pakai glyph resource-pack yang terhapus clean()
    let mut candidates = Vec::new();
    for i in bottom_start..menu.top_len {
        let Some(Some(s)) = menu.slots.get(i) else { continue };
        if is_shop_priced_slot(s) || is_inactive_nav_slot(s) || is_close_button(s) || is_non_nav_utility(s) {
            continue;
        }
        if matches!(s.id.as_str(), "arrow" | "spectral_arrow" | "tipped_arrow") {
            let col = i % 9;
            match role {
                NavRole::Next if col >= 5 => candidates.push(i),
                NavRole::Prev if col <= 3 => candidates.push(i),
                _ => {}
            }
        }
    }
    match role {
        NavRole::Next => candidates.into_iter().max(),
        NavRole::Prev => candidates.into_iter().min(),
        NavRole::Back => None,
    }
}

fn pick_role_slot(
    menu: &TopMenu,
    cfg: &ShopConfig,
    cand_opt: Option<usize>,
    configured_raw: i64,
    role: NavRole,
    bottom_start: usize,
) -> Option<usize> {
    if configured_raw < 0 {
        return None;
    }
    let explicit_bottom = find_role_in_range(menu, bottom_start, menu.top_len, role);
    let explicit_anywhere = explicit_bottom.or_else(|| {
        if role == NavRole::Back {
            find_role_in_range(menu, 0, bottom_start, NavRole::Back)
        } else {
            None
        }
    });
    let arrow_fallback = if explicit_anywhere.is_none() {
        find_bottom_arrow_role(menu, bottom_start, role)
    } else {
        None
    };

    if let Some(cand) = cand_opt {
        if let Some(Some(s)) = menu.slots.get(cand) {
            // Prioritas tertinggi: slot config user memang terdeteksi cocok rolenya
            if detect_nav_role(s) == Some(role) {
                return Some(cand);
            }
            // Jika ada slot lain yang JELAS tombol role tersebut (mis. Arrow Next di slot 50,
            // sedangkan slot default 53 cuma item info/dekorasi), dahulukan tombol yang jelas!
            if let Some(exp) = explicit_anywhere.or(arrow_fallback) {
                return Some(exp);
            }
            if is_valid_role_candidate(s, role, menu.top_len, cfg) && !is_non_nav_utility(s) {
                return Some(cand);
            }
        }
    }
    explicit_anywhere.or(arrow_fallback)
}

fn resolve_menu_nav(menu: &TopMenu, cfg: &ShopConfig, for_root: bool) -> ResolvedNav {
    let mut res = ResolvedNav::default();
    if !cfg.adaptive_nav {
        res.back_slot = (cfg.back_slot >= 0)
            .then_some(cfg.back_slot as usize)
            .filter(|&s| s < menu.top_len);
        res.next_slot = (cfg.next_slot >= 0)
            .then_some(cfg.next_slot as usize)
            .filter(|&s| s < menu.top_len);
        res.prev_slot = (cfg.prev_slot >= 0)
            .then_some(cfg.prev_slot as usize)
            .filter(|&s| s < menu.top_len);
        for &ex in &cfg.exclude_slots {
            if ex < menu.top_len {
                res.excluded_slots.insert(ex);
            }
        }
        if let Some(s) = res.back_slot {
            res.excluded_slots.insert(s);
        }
        if let Some(s) = res.next_slot {
            res.excluded_slots.insert(s);
        }
        if let Some(s) = res.prev_slot {
            res.excluded_slots.insert(s);
        }
        return res;
    }

    let cand_back = (cfg.back_slot >= 0)
        .then_some(cfg.back_slot as usize)
        .and_then(|raw| adapt_slot(raw, menu.top_len, cfg));
    let cand_next = (cfg.next_slot >= 0)
        .then_some(cfg.next_slot as usize)
        .and_then(|raw| adapt_slot(raw, menu.top_len, cfg));
    let cand_prev = (cfg.prev_slot >= 0)
        .then_some(cfg.prev_slot as usize)
        .and_then(|raw| adapt_slot(raw, menu.top_len, cfg));

    let eff_ref = normalize_ref_len(cfg.nav_ref_len);
    for &ex in &cfg.exclude_slots {
        if let Some(mapped) = adapt_slot(ex, menu.top_len, cfg) {
            if !for_root || menu.top_len == eff_ref || mapped == ex {
                res.excluded_slots.insert(mapped);
            }
        }
    }

    if for_root {
        // Di menu utama, hanya kecualikan slot nav bawaan jika slot tsb benar-benar
        // tombol navigasi/close/filler (jangan membuang kategori yg kebetulan di slot 45/49/53).
        for cand in [cand_back, cand_next, cand_prev].into_iter().flatten() {
            let is_nav_like = menu
                .slots
                .get(cand)
                .and_then(|x| x.as_ref())
                .map(|s| {
                    detect_nav_role(s).is_some()
                        || is_close_button(s)
                        || is_inactive_nav_slot(s)
                })
                .unwrap_or(false);
            if is_nav_like {
                res.excluded_slots.insert(cand);
            }
        }
        return res;
    }

    let bottom_start = if menu.top_len >= 9 && menu.top_len % 9 == 0 {
        menu.top_len - 9
    } else {
        0
    };

    res.next_slot = pick_role_slot(menu, cfg, cand_next, cfg.next_slot, NavRole::Next, bottom_start);
    res.prev_slot = pick_role_slot(menu, cfg, cand_prev, cfg.prev_slot, NavRole::Prev, bottom_start);
    res.back_slot = pick_role_slot(menu, cfg, cand_back, cfg.back_slot, NavRole::Back, bottom_start);

    if let Some(ns) = cand_next {
        if res.next_slot.is_none() {
            if let Some(Some(s)) = menu.slots.get(ns) {
                if is_inactive_nav_slot(s) {
                    res.excluded_slots.insert(ns);
                }
            }
        }
    }
    if let Some(ps) = cand_prev {
        if res.prev_slot.is_none() {
            if let Some(Some(s)) = menu.slots.get(ps) {
                if is_inactive_nav_slot(s) {
                    res.excluded_slots.insert(ps);
                }
            }
        }
    }

    if let Some(s) = res.back_slot {
        res.excluded_slots.insert(s);
    }
    if let Some(s) = res.next_slot {
        res.excluded_slots.insert(s);
    }
    if let Some(s) = res.prev_slot {
        res.excluded_slots.insert(s);
    }

    for i in bottom_start..menu.top_len {
        if let Some(Some(s)) = menu.slots.get(i) {
            if detect_nav_role(s).is_some() || is_close_button(s) || is_inactive_nav_slot(s) {
                res.excluded_slots.insert(i);
            }
        }
    }

    res
}

fn extract_price_hint(lore: &[String]) -> String {
    let mut hints = Vec::new();
    for line in lore {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let matches_price = trimmed.contains('$')
            || trimmed.contains('€')
            || trimmed.contains('£')
            || trimmed.contains('⛁')
            || lower.contains("rp")
            || lower.contains("coin")
            || lower.contains("money")
            || lower.contains("price")
            || lower.contains("harga")
            || lower.contains("buy")
            || lower.contains("beli")
            || lower.contains("sell")
            || lower.contains("jual")
            || lower.contains("cost")
            || lower.contains("worth")
            || lower.contains("token")
            || lower.contains("emerald");
        if matches_price {
            hints.push(trimmed.to_string());
            if hints.len() >= 2 {
                break;
            }
        }
    }
    hints.join(" · ")
}

fn kw_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(harga\s+beli|harga\s+jual|buy\s+price|sell\s+price|buy|purchase|beli|sell|jual|price|harga|cost|worth)\b")
            .unwrap()
    })
}

fn dis_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\b(disabled|n/a|none|not\s+buyable|cannot\s+buy|cannot\s+be\s+bought|tidak\s+bisa\s+dibeli|unbuyable|not\s+sellable|cannot\s+sell|cannot\s+be\s+sold|tidak\s+bisa\s+dijual|tidak\s+dapat\s+dijual|unsellable|non-sellable|tidak\s+ada)\b")
            .unwrap()
    })
}

fn num_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(\$|\brp\.?|\bidr\b|€|£|¥|⛁)?\s*([0-9][0-9.,]*)\s*(rb|ribu|jt|juta|miliar|k|m|b|t)?(\s*(?:\$|coins?|money|tokens?|emeralds?|xp|idr|x))?")
            .unwrap()
    })
}

fn parse_num_token(raw_num: &str, suf: &str) -> Option<f64> {
    let num_str = raw_num.trim_end_matches(|c| c == '.' || c == ',');
    if num_str.is_empty() {
        return None;
    }
    let mult = match suf.to_ascii_lowercase().as_str() {
        "" => 1.0,
        "k" | "rb" | "ribu" => 1_000.0,
        "m" | "jt" | "juta" => 1_000_000.0,
        "b" | "miliar" => 1_000_000_000.0,
        "t" => 1_000_000_000_000.0,
        _ => 1.0,
    };
    let has_dot = num_str.contains('.');
    let has_com = num_str.contains(',');
    let cleaned = if has_dot && has_com {
        let ld = num_str.rfind('.').unwrap_or(0);
        let lc = num_str.rfind(',').unwrap_or(0);
        if ld > lc && num_str.len() - ld - 1 <= 2 {
            num_str.replace(',', "")
        } else if lc > ld && num_str.len() - lc - 1 <= 2 {
            num_str.replace('.', "").replace(',', ".")
        } else {
            num_str.replace(['.', ','], "")
        }
    } else if has_com {
        let parts: Vec<&str> = num_str.split(',').collect();
        if parts.len() > 1 && parts[1..].iter().all(|p| p.len() == 3) && parts[0] != "0" {
            parts.concat()
        } else if parts.len() == 2 && parts[1].len() <= 2 {
            format!("{}.{}", parts[0], parts[1])
        } else {
            parts.concat()
        }
    } else if has_dot {
        let parts: Vec<&str> = num_str.split('.').collect();
        if parts.len() > 2 || (parts.len() == 2 && parts[1].len() == 3 && parts[0] != "0") {
            parts.concat()
        } else {
            num_str.to_string()
        }
    } else {
        num_str.to_string()
    };
    let val = cleaned.parse::<f64>().ok()? * mult;
    if val.is_finite() && val >= 0.0 {
        Some(val)
    } else {
        None
    }
}

fn extract_price_from_slice(sl: &str) -> Option<f64> {
    if dis_regex().is_match(sl) {
        return None;
    }
    let mut sub = sl;
    for sep in [":", "="] {
        if let Some((_, after)) = sl.split_once(sep) {
            if after.chars().any(|c| c.is_ascii_digit()) {
                sub = after;
                break;
            }
        }
    }
    let mut best: Option<f64> = None;
    let mut best_score: i32 = -1;
    for cap in num_regex().captures_iter(sub) {
        let pre = cap.get(1).is_some();
        let num_s = cap.get(2).map(|m| m.as_str()).unwrap_or("");
        let suf = cap.get(3).map(|m| m.as_str()).unwrap_or("");
        let post_trim = cap
            .get(4)
            .map(|m| m.as_str().trim().to_ascii_lowercase())
            .unwrap_or_default();
        if post_trim == "x" && !pre && suf.is_empty() {
            continue;
        }
        let Some(val) = parse_num_token(num_s, suf) else {
            continue;
        };
        let score = if pre || !suf.is_empty() || (!post_trim.is_empty() && post_trim != "x") {
            10
        } else {
            0
        };
        if score > best_score {
            best_score = score;
            best = Some(val);
        }
    }
    best
}

fn parse_buy_sell_prices(lore: &[String]) -> (Option<f64>, Option<f64>) {
    let mut buy: Option<f64> = None;
    let mut sell: Option<f64> = None;
    let mut generic: Option<f64> = None;
    let re = kw_regex();
    for line in lore {
        let matches: Vec<_> = re.find_iter(line).collect();
        if matches.is_empty() {
            continue;
        }
        for (idx, m) in matches.iter().enumerate() {
            let end = m.end();
            let nxt = matches.get(idx + 1).map(|n| n.start()).unwrap_or(line.len());
            let sl = &line[end..nxt];
            let kw = m.as_str().to_ascii_lowercase();
            let Some(val) = extract_price_from_slice(sl) else {
                continue;
            };
            if kw.contains("buy") || kw.contains("beli") || kw.contains("purchase") {
                if buy.is_none() {
                    buy = Some(val);
                }
            } else if kw.contains("sell") || kw.contains("jual") {
                if sell.is_none() {
                    sell = Some(val);
                }
            } else if generic.is_none() {
                generic = Some(val);
            }
        }
    }
    if buy.is_none() {
        buy = generic;
    }
    (buy, sell)
}

fn capture_top_menu(bot: &Client) -> Option<TopMenu> {
    let h = handle_of(bot)?;
    let all_slots = h.slots()?;
    let total = all_slots.len();
    if total == PLAYER_MENU_LEN || total < 37 {
        return None;
    }
    let top_len = total - 36;
    let title = h
        .title()
        .map(|t| crate::clean(&t.to_string()))
        .unwrap_or_default();
    let mut slots = Vec::with_capacity(top_len);
    let mut content_fp = format!("{top_len}|{title}|");
    let mut full_fp = format!("{top_len}|{title}|");
    for (i, item) in all_slots.iter().take(top_len).enumerate() {
        let Some(d) = item.as_present().filter(|_| item.is_present()) else {
            slots.push(None);
            continue;
        };
        let id = item_name(item);
        let x = extra_of(Some(bot), &id, d);
        let label = if x.label.trim().is_empty() {
            title_case_words(&id)
        } else {
            x.label.trim().to_string()
        };
        let lore_lines: Vec<String> = x
            .lore
            .iter()
            .map(|spans| plain_of_spans(spans).trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        let ench_texts: Vec<String> = x
            .ench
            .iter()
            .map(|(n, lvl)| format!("{} {}", title_case_words(n), lvl))
            .collect();
        let price_hint = extract_price_hint(&lore_lines);
        let (buy_price, sell_price) = parse_buy_sell_prices(&lore_lines);
        let count = d.count as i64;
        content_fp.push_str(&format!("{i}:{id}:{count}:{label}|"));
        full_fp.push_str(&format!("{i}:{id}:{count}:{label}:"));
        for l in &lore_lines {
            full_fp.push_str(l);
            full_fp.push(';');
        }
        full_fp.push('|');
        slots.push(Some(TopSlot {
            slot: i,
            id,
            count,
            label,
            lore_lines,
            ench_texts,
            enchanted: x.enchanted,
            hash: x.hash,
            pot: x.pot,
            price_hint,
            buy_price,
            sell_price,
        }));
    }
    Some(TopMenu {
        title,
        top_len,
        slots,
        content_fp,
        full_fp,
    })
}

fn emit_open_menu(bot: &Client) {
    let cfg = current_config();
    let payload = match capture_top_menu(bot) {
        Some(m) => {
            let slots: Vec<Value> = m
                .slots
                .iter()
                .enumerate()
                .map(|(idx, opt)| match opt {
                    Some(s) => json!({
                        "slot": idx,
                        "id": s.id,
                        "count": s.count,
                        "label": s.label,
                        "filler": is_glass_or_filler(&s.id, &s.label, cfg.skip_glass),
                        "hash": s.hash,
                        "pot": s.pot,
                        "e": s.enchanted,
                    }),
                    None => Value::Null,
                })
                .collect();
            json!({
                "type": "menu",
                "open_menu": {
                    "gui": true,
                    "title": m.title,
                    "top_len": m.top_len,
                    "slots": slots,
                }
            })
        }
        None => json!({
            "type": "menu",
            "open_menu": { "gui": false }
        }),
    };
    crate::web_emit(ID, "menu", false, payload);
}

fn cancelled(gen: u64) -> bool {
    SCAN_GEN.load(Ordering::SeqCst) != gen
}

async fn wait_stream_settle(bot: &Client, gen: u64, base_open_seq: u64, base_content_seq: u64) -> Option<TopMenu> {
    // Jika server baru saja kirim OpenScreen, tunggu ContainerSetContent (atau jeda hening ContainerSetSlot)
    // supaya tidak membaca menu yang masih setengah kosong.
    let deadline = Instant::now() + Duration::from_millis(950);
    loop {
        if cancelled(gen) {
            return None;
        }
        let st = pkt_snapshot();
        let opened_new = st.open_seq > base_open_seq;
        let got_content = st.content_seq > base_content_seq;
        let slot_quiet = st
            .last_slot_at
            .map(|t| t.elapsed() >= Duration::from_millis(180))
            .unwrap_or(true);

        if opened_new {
            if (got_content && slot_quiet) || st.last_packet_at.elapsed() >= Duration::from_millis(240) {
                if capture_top_menu(bot).is_some() {
                    break;
                }
            }
        } else if got_content && slot_quiet {
            break;
        } else if st.last_slot_at.is_some() && slot_quiet {
            break;
        } else if st.last_packet_at.elapsed() >= Duration::from_millis(220) {
            break;
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(45)).await;
    }
    capture_top_menu(bot)
}

async fn wait_open_settled(bot: &Client, gen: u64, base_pkt: &MenuPacketState, timeout_ms: u64) -> Option<TopMenu> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if cancelled(gen) {
            return None;
        }
        let st = pkt_snapshot();
        if st.seq > base_pkt.seq && capture_top_menu(bot).is_some() {
            return wait_stream_settle(bot, gen, base_pkt.open_seq, base_pkt.content_seq).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if capture_top_menu(bot).is_some() {
        return wait_stream_settle(bot, gen, base_pkt.open_seq, base_pkt.content_seq).await;
    }
    None
}

async fn open_main_menu(bot: &Client, cfg: &ShopConfig, gen: u64) -> Option<TopMenu> {
    if let Some(m) = capture_top_menu(bot) {
        return Some(m);
    }
    reopen_main_menu(bot, cfg, gen).await
}

async fn reopen_main_menu(bot: &Client, cfg: &ShopConfig, gen: u64) -> Option<TopMenu> {
    for attempt in 1..=2 {
        if cancelled(gen) {
            return None;
        }
        if let Some(h) = handle_of(bot) {
            if h.slots().map(|s| s.len() != PLAYER_MENU_LEN).unwrap_or(false) {
                h.close();
                tokio::time::sleep(Duration::from_millis(320)).await;
            }
        }
        let cmd = cfg.open_cmd.trim();
        if cmd.is_empty() {
            return capture_top_menu(bot);
        }
        let base_pkt = pkt_snapshot();
        if settings::enabled("relogin") {
            super::relogin::on_outgoing(cmd);
        }
        bot.chat(cmd);
        let initial_wait = cfg.open_delay_ms.min(700);
        tokio::time::sleep(Duration::from_millis(initial_wait)).await;
        let remain = (cfg.open_delay_ms.saturating_sub(initial_wait) + 3800).max(2500);
        if let Some(m) = wait_open_settled(bot, gen, &base_pkt, remain).await {
            return Some(m);
        }
        if attempt == 1 && !cancelled(gen) {
            // Beri napas ekstra jika server menerapkan cooldown singkat command /shop
            tokio::time::sleep(Duration::from_millis(1400)).await;
        }
    }
    None
}

enum MenuChange {
    Changed(TopMenu),
    Unchanged,
    Closed,
    Cancelled,
}

async fn pace_before_click(delay_ms: u64, gen: u64) -> bool {
    let wait = {
        let g = LAST_CLICK_AT.lock().unwrap();
        g.and_then(|t| {
            let need = Duration::from_millis(delay_ms);
            need.checked_sub(t.elapsed())
        })
    };
    if let Some(w) = wait {
        if w > Duration::from_millis(10) {
            let step = w.min(Duration::from_millis(5000));
            tokio::time::sleep(step).await;
        }
    }
    !cancelled(gen)
}

async fn click_and_wait_change(
    bot: &Client,
    slot: usize,
    prev_menu: &TopMenu,
    delay_ms: u64,
    gen: u64,
) -> MenuChange {
    if !pace_before_click(delay_ms, gen).await {
        return MenuChange::Cancelled;
    }

    // Pastikan carried kosong agar simulate_click Azalea selalu mengirim klik ambil yang bersih.
    let _ = bot.query_self::<&mut Inventory, _>(|mut inv| {
        inv.carried = ItemStack::Empty;
    });

    let Some(h) = handle_of(bot) else {
        return MenuChange::Closed;
    };

    let base_pkt = pkt_snapshot();
    h.left_click(slot);
    *LAST_CLICK_AT.lock().unwrap() = Some(Instant::now());

    // Tunggu respons paket ASLI dari server (bukan mutasi lokal simulate_click!).
    let deadline = Instant::now() + Duration::from_millis(2800);
    let mut closed_since: Option<Instant> = None;

    while Instant::now() < deadline {
        if cancelled(gen) {
            return MenuChange::Cancelled;
        }

        let st = pkt_snapshot();
        if st.seq > base_pkt.seq {
            if capture_top_menu(bot).is_none() {
                // Sebagian plugin menutup menu sejenak sebelum membuka halaman baru; tunggu maks 950ms.
                let first_close = *closed_since.get_or_insert_with(Instant::now);
                if first_close.elapsed() >= Duration::from_millis(950) {
                    return MenuChange::Closed;
                }
                tokio::time::sleep(Duration::from_millis(45)).await;
                continue;
            }
            closed_since = None;
            let settled = wait_stream_settle(bot, gen, base_pkt.open_seq, base_pkt.content_seq).await;
            match settled {
                Some(m) => {
                    if m.content_fp != prev_menu.content_fp || m.full_fp != prev_menu.full_fp {
                        return MenuChange::Changed(m);
                    }
                    // Server merespons (mis. membatalkan klik & mengembalikan slot) dengan isi yang sama persis.
                    return MenuChange::Unchanged;
                }
                None => {
                    if cancelled(gen) {
                        return MenuChange::Cancelled;
                    }
                    closed_since.get_or_insert_with(Instant::now);
                }
            }
        } else if capture_top_menu(bot).is_none() {
            let first_close = *closed_since.get_or_insert_with(Instant::now);
            if first_close.elapsed() >= Duration::from_millis(950) {
                return MenuChange::Closed;
            }
        } else {
            closed_since = None;
        }

        tokio::time::sleep(Duration::from_millis(45)).await;
    }

    match capture_top_menu(bot) {
        Some(m) if m.content_fp != prev_menu.content_fp || m.full_fp != prev_menu.full_fp => {
            MenuChange::Changed(m)
        }
        Some(_) => MenuChange::Unchanged,
        None => MenuChange::Closed,
    }
}

async fn click_with_retry(
    bot: &Client,
    slot: usize,
    prev_menu: &TopMenu,
    delay_ms: u64,
    gen: u64,
) -> MenuChange {
    match click_and_wait_change(bot, slot, prev_menu, delay_ms, gen).await {
        MenuChange::Unchanged => {
            if cancelled(gen) {
                return MenuChange::Cancelled;
            }
            // Retry 1x bila server menahan klik karena click cooldown singkat
            let retry_delay = delay_ms.max(550) + 350;
            click_and_wait_change(bot, slot, prev_menu, retry_delay, gen).await
        }
        other => other,
    }
}

fn looks_like_root(cur: &TopMenu, root: &TopMenu, cfg: &ShopConfig) -> bool {
    if cur.content_fp == root.content_fp {
        return true;
    }
    if cur.top_len != root.top_len {
        return false;
    }
    let nav = resolve_menu_nav(root, cfg, true);
    let mut checks = 0usize;
    let mut matches = 0usize;
    for i in 0..root.top_len {
        if nav.excluded_slots.contains(&i) {
            continue;
        }
        match (&root.slots[i], &cur.slots[i]) {
            (Some(a), Some(b)) if !is_glass_or_filler(&a.id, &a.label, cfg.skip_glass) => {
                checks += 1;
                if a.id == b.id && a.label == b.label {
                    matches += 1;
                }
            }
            (None, None) => {}
            _ => {
                checks += 1;
            }
        }
    }
    checks > 0 && matches * 10 >= checks * 7
}

fn is_confirm_gui(menu: &TopMenu) -> bool {
    let t = menu.title.to_ascii_lowercase();
    if t.contains("confirm")
        || t.contains("konfirmasi")
        || t.contains("buying ")
        || t.contains("selling ")
        || t.contains("amount")
        || t.contains("jumlah")
    {
        return true;
    }
    let mut has_confirm_btn = false;
    let mut has_cancel_btn = false;
    for s in menu.slots.iter().flatten() {
        let lbl = s.label.trim().to_ascii_lowercase();
        if lbl == "confirm" || lbl == "konfirmasi" || lbl.contains("confirm purchase") || lbl.contains("confirm sell") {
            has_confirm_btn = true;
        }
        if lbl == "cancel" || lbl == "batal" || lbl.contains("cancel purchase") {
            has_cancel_btn = true;
        }
    }
    has_confirm_btn && has_cancel_btn
}

fn slot_looks_like_shop_item(s: &TopSlot) -> bool {
    if is_shop_priced_slot(s) || !s.price_hint.is_empty() {
        return true;
    }
    let lore = s.lore_lines.join(" ").to_ascii_lowercase();
    lore.contains("left click")
        || lore.contains("right click")
        || lore.contains("left-click")
        || lore.contains("right-click")
        || lore.contains("klik kiri")
        || lore.contains("klik kanan")
        || lore.contains("middle click")
        || lore.contains("shift")
        || lore.contains("quantity")
        || lore.contains("stok")
}

fn is_sub_category_hub(menu: &TopMenu, cfg: &ShopConfig, depth: usize) -> bool {
    if depth >= MAX_SCAN_DEPTH || is_confirm_gui(menu) {
        return false;
    }
    let nav = resolve_menu_nav(menu, cfg, false);
    if nav.next_slot.is_some() || nav.prev_slot.is_some() {
        return false;
    }
    let mut item_like = 0usize;
    let mut unpriced_cand = 0usize;
    for s in menu.slots.iter().flatten() {
        if nav.excluded_slots.contains(&s.slot)
            || is_glass_or_filler(&s.id, &s.label, cfg.skip_glass)
            || is_close_button(s)
            || is_non_nav_utility(s)
        {
            continue;
        }
        if slot_looks_like_shop_item(s) {
            item_like += 1;
        } else {
            unpriced_cand += 1;
        }
    }
    item_like == 0 && unpriced_cand > 0 && unpriced_cand <= 27
}

fn slot_to_item_json(
    s: &TopSlot,
    category: &str,
    path: &[usize],
    page: usize,
) -> Value {
    let cat_slot = path.first().map(|&x| x as i64).unwrap_or(-1);
    let cnt = s.count.max(1) as f64;
    let unit_buy = s.buy_price.map(|p| p / cnt);
    let unit_sell = s.sell_price.map(|p| p / cnt);
    json!({
        "id": s.id,
        "label": s.label,
        "count": s.count,
        "category": category,
        "category_slot": cat_slot,
        "path": path,
        "page": page,
        "slot": s.slot,
        "price": s.price_hint,
        "buy_price": s.buy_price,
        "sell_price": s.sell_price,
        "unit_buy_price": unit_buy,
        "unit_sell_price": unit_sell,
        "lore": s.lore_lines,
        "ench": s.ench_texts,
        "e": s.enchanted,
        "hash": s.hash,
        "pot": s.pot,
    })
}

fn record_page_items(
    menu: &TopMenu,
    nav: &ResolvedNav,
    skip_glass: bool,
    category: &str,
    path: &[usize],
    page: usize,
    out: &mut Vec<Value>,
) {
    for opt in &menu.slots {
        let Some(s) = opt else { continue };
        if nav.excluded_slots.contains(&s.slot) {
            continue;
        }
        if is_glass_or_filler(&s.id, &s.label, skip_glass) {
            continue;
        }
        if detect_nav_role(s).is_some() || is_close_button(s) {
            continue;
        }
        out.push(slot_to_item_json(s, category, path, page));
    }
}

fn page_content_signature(menu: &TopMenu, nav: &ResolvedNav, skip_glass: bool) -> (usize, String) {
    let mut count = 0usize;
    let mut sig = String::new();
    for opt in &menu.slots {
        let Some(s) = opt else { continue };
        if nav.excluded_slots.contains(&s.slot) {
            continue;
        }
        if is_glass_or_filler(&s.id, &s.label, skip_glass) {
            continue;
        }
        if detect_nav_role(s).is_some() || is_close_button(s) {
            continue;
        }
        count += 1;
        sig.push_str(&format!("{}:{}:{}:{};", s.slot, s.id, s.count, s.label));
    }
    (count, sig)
}

async fn scan_current_pages(
    bot: &Client,
    cfg: &ShopConfig,
    gen: u64,
    initial_menu: TopMenu,
    category_name: &str,
    path: &[usize],
    cat_index: usize,
    cat_total: usize,
    total_before: usize,
    root_opt: Option<&TopMenu>,
    out: &mut Vec<Value>,
) -> bool {
    let mut cur = initial_menu;
    let mut seen_sigs = HashSet::new();

    for page in 1..=cfg.max_pages {
        if cancelled(gen) {
            return false;
        }
        let nav = resolve_menu_nav(&cur, cfg, false);
        let (item_cnt, content_sig) = page_content_signature(&cur, &nav, cfg.skip_glass);
        if page > 1 && item_cnt == 0 {
            break;
        }
        if !seen_sigs.insert(content_sig) {
            break;
        }
        record_page_items(&cur, &nav, cfg.skip_glass, category_name, path, page, out);
        set_progress(ScanProgress {
            running: true,
            phase: format!("Memindai {category_name} · Hal {page}"),
            category: category_name.to_string(),
            page,
            cat_index,
            cat_total,
            found_count: total_before + out.len(),
            error: String::new(),
        });

        let Some(ns) = nav.next_slot else { break };
        if ns >= cur.top_len {
            break;
        }
        let Some(nav_item) = cur.slots.get(ns).and_then(|x| x.as_ref()) else {
            break;
        };
        if is_inactive_nav_slot(nav_item) {
            break;
        }

        match click_with_retry(bot, ns, &cur, cfg.click_delay_ms, gen).await {
            MenuChange::Changed(next_menu) => {
                if let Some(root) = root_opt {
                    if looks_like_root(&next_menu, root, cfg) {
                        break;
                    }
                }
                let next_nav = resolve_menu_nav(&next_menu, cfg, false);
                let (_, next_sig) = page_content_signature(&next_menu, &next_nav, cfg.skip_glass);
                if seen_sigs.contains(&next_sig) {
                    break;
                }
                cur = next_menu;
            }
            MenuChange::Unchanged => break,
            MenuChange::Closed => break,
            MenuChange::Cancelled => return false,
        }
    }
    true
}

fn save_scan_items(items: Vec<Value>, categories_count: usize) {
    ensure_server_entry();
    let k = server_key();
    if k.is_empty() {
        return;
    }
    let mut root = storage::get(ID);
    root["servers"][&k]["items"] = Value::Array(items);
    root["servers"][&k]["last_scan_ms"] = json!(now_epoch_ms());
    root["servers"][&k]["categories_count"] = json!(categories_count);
    storage::save(ID, root);
}

fn load_existing_items() -> Vec<Value> {
    let k = server_key();
    if k.is_empty() {
        return Vec::new();
    }
    let root = storage::get(ID);
    root["servers"][&k]["items"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn merge_category_items(
    existing: &[Value],
    path: &[usize],
    cat_name: &str,
    new_items: Vec<Value>,
) -> (Vec<Value>, usize) {
    let mut merged = Vec::new();
    let mut cats = HashSet::new();
    let path_json = json!(path);
    let cat_slot = path.first().map(|&x| x as i64).unwrap_or(-1);

    for it in existing {
        let same_path = it["path"].is_array() && it["path"] == path_json;
        let same_legacy = !it["path"].is_array()
            && cat_slot >= 0
            && it["category_slot"].as_i64() == Some(cat_slot);
        let same_name_only = path.is_empty() && it["category"].as_str() == Some(cat_name);
        if same_path || same_legacy || same_name_only {
            continue;
        }
        if let Some(c) = it["category"].as_str() {
            if !c.is_empty() {
                cats.insert(c.to_string());
            }
        }
        merged.push(it.clone());
    }
    if !new_items.is_empty() {
        cats.insert(cat_name.to_string());
    }
    merged.extend(new_items);
    (merged, cats.len())
}

#[derive(Clone)]
struct ScanTarget {
    path: Vec<usize>,
    label: String,
    depth: usize,
}

async fn return_to_root(
    bot: &Client,
    cfg: &ShopConfig,
    cur_root: &TopMenu,
    steps_deep: usize,
    gen: u64,
) -> Option<TopMenu> {
    for _ in 0..steps_deep.max(1) {
        if cancelled(gen) {
            return None;
        }
        if let Some(cur_now) = capture_top_menu(bot) {
            if looks_like_root(&cur_now, cur_root, cfg) {
                return Some(cur_now);
            }
            if cfg.back_slot >= 0 {
                let cur_nav = resolve_menu_nav(&cur_now, cfg, false);
                if let Some(bs) = cur_nav.back_slot {
                    if bs < cur_now.top_len && cur_now.slots.get(bs).and_then(|x| x.as_ref()).is_some() {
                        match click_with_retry(bot, bs, &cur_now, cfg.click_delay_ms, gen).await {
                            MenuChange::Changed(m) => {
                                if looks_like_root(&m, cur_root, cfg) {
                                    return Some(m);
                                }
                            }
                            MenuChange::Cancelled => return None,
                            _ => {}
                        }
                    }
                }
            }
        }
    }
    if !cfg.open_cmd.trim().is_empty() {
        return reopen_main_menu(bot, cfg, gen).await;
    }
    None
}

async fn navigate_to_parent(
    bot: &Client,
    cfg: &ShopConfig,
    cur_root: &mut TopMenu,
    parent_path: &[usize],
    gen: u64,
) -> Option<TopMenu> {
    let mut cur = match capture_top_menu(bot) {
        Some(m) if looks_like_root(&m, cur_root, cfg) => m,
        _ => {
            if let Some(back_m) = return_to_root(bot, cfg, cur_root, 1, gen).await {
                *cur_root = back_m.clone();
                back_m
            } else {
                return None;
            }
        }
    };
    for &step_slot in parent_path {
        if cancelled(gen) {
            return None;
        }
        if step_slot >= cur.top_len {
            return None;
        }
        match click_with_retry(bot, step_slot, &cur, cfg.click_delay_ms, gen).await {
            MenuChange::Changed(next) => cur = next,
            _ => return None,
        }
    }
    Some(cur)
}

async fn run_scan(bot: Client, gen: u64, mode: String, payload: Value) {
    struct Guard(u64);
    impl Drop for Guard {
        fn drop(&mut self) {
            if SCAN_GEN.load(Ordering::SeqCst) == self.0 {
                SCANNING.store(false, Ordering::SeqCst);
            }
        }
    }
    let _guard = Guard(gen);

    ensure_server_entry();
    let cfg = current_config();

    if super::autoeat::is_busy() {
        super::autoeat::cancel_active(&bot);
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    set_progress(ScanProgress {
        running: true,
        phase: "Membuka menu shop...".into(),
        ..Default::default()
    });

    let root_opt = if mode == "current" {
        open_main_menu(&bot, &cfg, gen).await
    } else if !cfg.open_cmd.trim().is_empty() {
        reopen_main_menu(&bot, &cfg, gen).await
    } else {
        open_main_menu(&bot, &cfg, gen).await
    };

    let Some(root_menu) = root_opt else {
        set_progress(ScanProgress {
            running: false,
            phase: String::new(),
            error: if cfg.open_cmd.trim().is_empty() {
                "Tidak ada menu GUI terbuka. Buka shop dulu lewat Monitor atau isi perintah buka (mis. /shop).".into()
            } else {
                format!(
                    "Menu tidak terbuka setelah '{}'. Pastikan bot sudah login & tidak terkena cooldown.",
                    cfg.open_cmd
                )
            },
            ..Default::default()
        });
        emit_open_menu(&bot);
        return;
    };

    if mode == "current" {
        let cat_name = if root_menu.title.trim().is_empty() {
            "Menu Terbuka".to_string()
        } else {
            root_menu.title.clone()
        };
        let mut new_items = Vec::new();
        let ok = scan_current_pages(
            &bot,
            &cfg,
            gen,
            root_menu,
            &cat_name,
            &[],
            1,
            1,
            0,
            None,
            &mut new_items,
        )
        .await;
        if !ok || cancelled(gen) {
            set_progress(ScanProgress {
                running: false,
                phase: "Scan dihentikan".into(),
                found_count: new_items.len(),
                ..Default::default()
            });
            return;
        }
        let existing = load_existing_items();
        let added = new_items.len();
        let (merged, cat_cnt) = merge_category_items(&existing, &[], &cat_name, new_items);
        save_scan_items(merged.clone(), cat_cnt);
        emit_data();
        emit_open_menu(&bot);
        set_progress(ScanProgress {
            running: false,
            phase: format!("Selesai (Menu Terbuka): {added} item dipindai (total tersimpan: {}).", merged.len()),
            found_count: merged.len(),
            ..Default::default()
        });
        crate::log(format!("shopscanner: scan menu terbuka selesai ({added} item)"));
        return;
    }

    if mode == "single_cat" {
        let mut path: Vec<usize> = payload["path"]
            .as_array()
            .map(|a| a.iter().filter_map(|x| x.as_u64().map(|n| n as usize)).collect())
            .unwrap_or_default();
        if path.is_empty() {
            if let Some(cs) = payload["category_slot"].as_i64().filter(|&x| x >= 0) {
                path.push(cs as usize);
            }
        }
        if path.is_empty() {
            set_progress(ScanProgress {
                running: false,
                error: "Kategori ini tidak punya slot/path untuk di-scan ulang.".into(),
                ..Default::default()
            });
            return;
        }
        let cat_label = payload["category"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                root_menu
                    .slots
                    .get(path[0])
                    .and_then(|x| x.as_ref())
                    .map(|s| s.label.clone())
                    .unwrap_or_else(|| format!("Slot {}", path[0]))
            });

        let mut cur_root = root_menu.clone();
        let parent_path = &path[..path.len() - 1];
        let target_slot = *path.last().unwrap();
        let Some(parent_menu) = navigate_to_parent(&bot, &cfg, &mut cur_root, parent_path, gen).await else {
            set_progress(ScanProgress {
                running: false,
                error: format!("Gagal masuk ke induk kategori '{cat_label}'."),
                ..Default::default()
            });
            return;
        };
        let sub_menu = match click_with_retry(&bot, target_slot, &parent_menu, cfg.click_delay_ms, gen).await {
            MenuChange::Changed(m) => m,
            _ => {
                set_progress(ScanProgress {
                    running: false,
                    error: format!("Kategori '{cat_label}' gagal dibuka."),
                    ..Default::default()
                });
                emit_open_menu(&bot);
                return;
            }
        };
        let mut new_items = Vec::new();
        let ok = scan_current_pages(
            &bot,
            &cfg,
            gen,
            sub_menu,
            &cat_label,
            &path,
            1,
            1,
            0,
            Some(&cur_root),
            &mut new_items,
        )
        .await;
        if !ok || cancelled(gen) {
            set_progress(ScanProgress {
                running: false,
                phase: "Scan ulang dibatalkan".into(),
                ..Default::default()
            });
            return;
        }
        if let Some(h) = handle_of(&bot) {
            if h.slots().map(|s| s.len() != PLAYER_MENU_LEN).unwrap_or(false) {
                h.close();
            }
        }
        let existing = load_existing_items();
        let added = new_items.len();
        let (merged, cat_cnt) = merge_category_items(&existing, &path, &cat_label, new_items);
        save_scan_items(merged.clone(), cat_cnt);
        emit_data();
        refresh_monitor_view(&bot);
        emit_open_menu(&bot);
        set_progress(ScanProgress {
            running: false,
            phase: format!("Scan ulang '{cat_label}' selesai: {added} item diperbarui."),
            found_count: merged.len(),
            ..Default::default()
        });
        crate::log(format!("shopscanner: scan ulang kategori '{cat_label}' selesai ({added} item)"));
        return;
    }

    // Mode "full": cek apakah menu utama langsung berisi item jual/beli tanpa kategori
    let root_nav = resolve_menu_nav(&root_menu, &cfg, true);
    let mut direct_priced = 0usize;
    let mut root_candidates: Vec<usize> = Vec::new();
    if !cfg.category_slots.is_empty() {
        root_candidates = cfg
            .category_slots
            .iter()
            .copied()
            .filter(|&s| {
                s < root_menu.top_len
                    && root_menu.slots.get(s).and_then(|x| x.as_ref()).is_some()
            })
            .collect();
    } else {
        for opt in &root_menu.slots {
            let Some(s) = opt else { continue };
            if root_nav.excluded_slots.contains(&s.slot)
                || is_glass_or_filler(&s.id, &s.label, cfg.skip_glass)
                || is_close_button(s)
            {
                continue;
            }
            if is_shop_priced_slot(s) {
                direct_priced += 1;
            } else if !is_non_nav_utility(s) {
                root_candidates.push(s.slot);
            }
        }
    }

    if root_candidates.is_empty() && direct_priced > 0 {
        let cat_name = if root_menu.title.trim().is_empty() {
            "Shop".to_string()
        } else {
            root_menu.title.clone()
        };
        let mut items = Vec::new();
        let ok = scan_current_pages(
            &bot, &cfg, gen, root_menu, &cat_name, &[], 1, 1, 0, None, &mut items,
        )
        .await;
        if ok && !cancelled(gen) {
            let cnt = items.len();
            save_scan_items(items, 1);
            emit_data();
            refresh_monitor_view(&bot);
            emit_open_menu(&bot);
            set_progress(ScanProgress {
                running: false,
                phase: format!("Scan selesai: {cnt} item (1 halaman/kategori) tersimpan."),
                cat_index: 1,
                cat_total: 1,
                found_count: cnt,
                ..Default::default()
            });
        }
        return;
    }

    if root_candidates.is_empty() {
        set_progress(ScanProgress {
            running: false,
            error: "Tidak ada slot kategori ditemukan di menu utama. Cek pengaturan Exclude / Slot Kategori.".into(),
            ..Default::default()
        });
        emit_open_menu(&bot);
        return;
    }

    let mut queue: Vec<ScanTarget> = root_candidates
        .iter()
        .map(|&s| {
            let lbl = root_menu
                .slots
                .get(s)
                .and_then(|x| x.as_ref())
                .map(|t| t.label.clone())
                .unwrap_or_else(|| format!("Slot {s}"));
            ScanTarget {
                path: vec![s],
                label: lbl,
                depth: 1,
            }
        })
        .collect();

    let mut all_items: Vec<Value> = Vec::new();
    let mut cur_root = root_menu.clone();
    let mut scanned_cats = 0usize;
    let mut skipped_notes: Vec<String> = Vec::new();
    let mut reopen_fail_streak = 0usize;
    let mut idx = 0usize;

    while idx < queue.len() {
        if cancelled(gen) {
            break;
        }
        let target = queue[idx].clone();
        let total_cats = queue.len();
        idx += 1;

        set_progress(ScanProgress {
            running: true,
            phase: format!("Membuka kategori {}/{} ({})...", idx, total_cats, target.label),
            category: target.label.clone(),
            page: 0,
            cat_index: idx,
            cat_total: total_cats,
            found_count: all_items.len(),
            error: String::new(),
        });

        let parent_path = &target.path[..target.path.len() - 1];
        let target_slot = *target.path.last().unwrap();

        let Some(parent_menu) = navigate_to_parent(&bot, &cfg, &mut cur_root, parent_path, gen).await else {
            reopen_fail_streak += 1;
            skipped_notes.push(format!("{} (gagal buka root)", target.label));
            if reopen_fail_streak >= 2 {
                if !all_items.is_empty() {
                    save_scan_items(all_items.clone(), scanned_cats);
                    emit_data();
                }
                set_progress(ScanProgress {
                    running: false,
                    cat_index: idx,
                    cat_total: total_cats,
                    found_count: all_items.len(),
                    error: "Gagal kembali ke menu utama shop setelah 2x percobaan. Cek Slot Back atau Perintah Buka.".into(),
                    ..Default::default()
                });
                emit_open_menu(&bot);
                return;
            }
            continue;
        };
        reopen_fail_streak = 0;

        let opened_menu = match click_with_retry(&bot, target_slot, &parent_menu, cfg.click_delay_ms, gen).await {
            MenuChange::Changed(m) => m,
            MenuChange::Unchanged => {
                skipped_notes.push(format!("{} (tidak berubah)", target.label));
                continue;
            }
            MenuChange::Closed => {
                skipped_notes.push(format!("{} (menutup menu)", target.label));
                if let Some(reopened) = reopen_main_menu(&bot, &cfg, gen).await {
                    cur_root = reopened;
                    reopen_fail_streak = 0;
                } else {
                    reopen_fail_streak += 1;
                }
                continue;
            }
            MenuChange::Cancelled => break,
        };

        if looks_like_root(&opened_menu, &cur_root, &cfg) || is_confirm_gui(&opened_menu) {
            skipped_notes.push(format!("{} (bukan daftar item)", target.label));
            continue;
        }

        if is_sub_category_hub(&opened_menu, &cfg, target.depth) {
            let sub_nav = resolve_menu_nav(&opened_menu, &cfg, false);
            let mut sub_targets = Vec::new();
            for opt in &opened_menu.slots {
                let Some(s) = opt else { continue };
                if sub_nav.excluded_slots.contains(&s.slot)
                    || is_glass_or_filler(&s.id, &s.label, cfg.skip_glass)
                    || is_close_button(s)
                    || is_non_nav_utility(s)
                {
                    continue;
                }
                let mut child_path = target.path.clone();
                child_path.push(s.slot);
                sub_targets.push(ScanTarget {
                    path: child_path,
                    label: format!("{} › {}", target.label, s.label),
                    depth: target.depth + 1,
                });
            }
            if !sub_targets.is_empty() {
                for (offset, st) in sub_targets.into_iter().enumerate() {
                    queue.insert(idx + offset, st);
                }
                continue;
            }
        }

        let mut cat_items = Vec::new();
        let ok = scan_current_pages(
            &bot,
            &cfg,
            gen,
            opened_menu,
            &target.label,
            &target.path,
            idx,
            queue.len(),
            all_items.len(),
            Some(&cur_root),
            &mut cat_items,
        )
        .await;

        if !cat_items.is_empty() {
            scanned_cats += 1;
            all_items.extend(cat_items);
            // Simpan bertahap per kategori supaya hasil aman & langsung terlihat di tab Shop
            save_scan_items(all_items.clone(), scanned_cats);
            emit_data();
        } else {
            skipped_notes.push(format!("{} (0 item)", target.label));
        }

        if !ok || cancelled(gen) {
            break;
        }
    }

    if cancelled(gen) {
        if !all_items.is_empty() {
            save_scan_items(all_items.clone(), scanned_cats);
            emit_data();
        }
        set_progress(ScanProgress {
            running: false,
            phase: format!("Dihentikan ({} item sempat tersimpan)", all_items.len()),
            found_count: all_items.len(),
            ..Default::default()
        });
        emit_open_menu(&bot);
        return;
    }

    if let Some(h) = handle_of(&bot) {
        if h.slots().map(|s| s.len() != PLAYER_MENU_LEN).unwrap_or(false) {
            h.close();
        }
    }

    let total_found = all_items.len();
    save_scan_items(all_items, scanned_cats);
    emit_data();
    refresh_monitor_view(&bot);
    emit_open_menu(&bot);

    let skip_summary = if skipped_notes.is_empty() {
        String::new()
    } else {
        let preview: Vec<&str> = skipped_notes.iter().take(3).map(|s| s.as_str()).collect();
        let more = if skipped_notes.len() > 3 {
            format!(" +{} lainnya", skipped_notes.len() - 3)
        } else {
            String::new()
        };
        format!(" · dilewati {}: {}{}", skipped_notes.len(), preview.join(", "), more)
    };

    let phase_msg = format!(
        "Scan selesai: {total_found} item dari {scanned_cats}/{} kategori tersimpan{skip_summary}.",
        queue.len()
    );
    set_progress(ScanProgress {
        running: false,
        phase: phase_msg.clone(),
        cat_index: queue.len(),
        cat_total: queue.len(),
        found_count: total_found,
        ..Default::default()
    });
    crate::log(format!("shopscanner: {phase_msg}"));
}

async fn open_target_page(
    bot: Client,
    gen: u64,
    path: Vec<usize>,
    page: usize,
    target_slot: i64,
) {
    struct OpenGuard;
    impl Drop for OpenGuard {
        fn drop(&mut self) {
            OPENING_TARGET.store(false, Ordering::SeqCst);
        }
    }
    OPENING_TARGET.store(true, Ordering::SeqCst);
    let _guard = OpenGuard;

    let cfg = current_config();
    set_progress(ScanProgress {
        running: false,
        phase: "Membuka halaman item di server...".into(),
        ..Default::default()
    });

    let root = if !cfg.open_cmd.trim().is_empty() {
        reopen_main_menu(&bot, &cfg, gen).await
    } else {
        open_main_menu(&bot, &cfg, gen).await
    };
    let Some(mut cur) = root else {
        set_progress(ScanProgress {
            running: false,
            error: "Gagal membuka menu shop. Pastikan perintah buka (/shop) sesuai.".into(),
            ..Default::default()
        });
        return;
    };

    for &step_slot in &path {
        if cancelled(gen) {
            return;
        }
        if step_slot >= cur.top_len {
            set_progress(ScanProgress {
                running: false,
                error: format!("Slot kategori {step_slot} melebihi ukuran menu."),
                ..Default::default()
            });
            return;
        }
        match click_with_retry(&bot, step_slot, &cur, cfg.click_delay_ms, gen).await {
            MenuChange::Changed(next) => cur = next,
            _ => {
                set_progress(ScanProgress {
                    running: false,
                    error: format!("Kategori slot {step_slot} gagal dibuka."),
                    ..Default::default()
                });
                return;
            }
        }
    }

    if page > 1 {
        for _ in 1..page {
            if cancelled(gen) {
                return;
            }
            let cur_nav = resolve_menu_nav(&cur, &cfg, false);
            let Some(ns) = cur_nav.next_slot else {
                break;
            };
            if ns >= cur.top_len {
                break;
            }
            match click_with_retry(&bot, ns, &cur, cfg.click_delay_ms, gen).await {
                MenuChange::Changed(next) => cur = next,
                _ => break,
            }
        }
    }

    refresh_monitor_view(&bot);
    emit_open_menu(&bot);
    set_progress(ScanProgress {
        running: false,
        phase: if target_slot >= 0 {
            format!("Halaman {page} terbuka — lihat Slot #{target_slot} di tab Monitor!")
        } else {
            format!("Halaman {page} terbuka di tab Monitor!")
        },
        ..Default::default()
    });
}

pub async fn on_event(_bot: &Client, event: &Event) {
    match event {
        Event::Login => {
            if settings::enabled(ID) {
                ensure_server_entry();
                emit_data();
            }
        }
        Event::Disconnect(_) => {
            SCAN_GEN.fetch_add(1, Ordering::SeqCst);
            SCANNING.store(false, Ordering::SeqCst);
            OPENING_TARGET.store(false, Ordering::SeqCst);
        }
        _ => {}
    }
}

pub async fn dispatch_web(bot: &Client, action: &str, payload: &Value) {
    match action {
        "refresh" => {
            ensure_server_entry();
            emit_data();
            emit_progress();
            emit_open_menu(bot);
        }
        "probe_menu" => {
            emit_open_menu(bot);
        }
        "save_config" => {
            update_config_from_json(payload);
            emit_data();
            emit_open_menu(bot);
        }
        "clear_cache" => {
            save_scan_items(Vec::new(), 0);
            emit_data();
            set_progress(ScanProgress {
                running: false,
                phase: "Cache item server ini dibersihkan.".into(),
                ..Default::default()
            });
        }
        "scan_stop" => {
            SCAN_GEN.fetch_add(1, Ordering::SeqCst);
            SCANNING.store(false, Ordering::SeqCst);
            set_progress(ScanProgress {
                running: false,
                phase: "Menghentikan scan...".into(),
                ..Default::default()
            });
        }
        "scan_start" => {
            if payload["config"].is_object() {
                update_config_from_json(&payload["config"]);
                emit_data();
            }
            if SCANNING.swap(true, Ordering::SeqCst) {
                emit_progress();
                return;
            }
            let mode = payload["mode"].as_str().unwrap_or("full").to_string();
            let gen = SCAN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
            let b = bot.clone();
            let pl = payload.clone();
            tokio::spawn(async move {
                run_scan(b, gen, mode, pl).await;
            });
        }
        "open_target" => {
            if SCANNING.load(Ordering::SeqCst) {
                set_progress(ScanProgress {
                    running: true,
                    error: "Tunggu atau hentikan scan dulu sebelum membuka item.".into(),
                    ..Default::default()
                });
                return;
            }
            let mut path: Vec<usize> = payload["path"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x.as_u64().map(|n| n as usize)).collect())
                .unwrap_or_default();
            if path.is_empty() {
                if let Some(cs) = payload["category_slot"].as_i64().filter(|&x| x >= 0) {
                    path.push(cs as usize);
                }
            }
            let page = payload["page"].as_u64().unwrap_or(1).max(1) as usize;
            let target_slot = payload["slot"].as_i64().unwrap_or(-1);
            let gen = SCAN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
            let b = bot.clone();
            tokio::spawn(async move {
                open_target_page(b, gen, path, page, target_slot).await;
            });
        }
        _ => {}
    }
}
