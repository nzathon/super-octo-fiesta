// Modul Auto klik: tahan klik kiri (hancurkan blok yang sedang dilihat) dan/atau klik kanan berulang (pakai item).
// API (source azalea 0.16.0+mc26.2, client_impl/mining.rs dan interact.rs):
// - Client::left_click_mine(enabled: bool): bot menggali blok yang dilihat selama masih terjangkau.
// - Client::start_mining(pos: BlockPos): pemicu ulang jika LeftClickMine belum mulai menggali atau raycast meleset.
// - Client::hit_result(): cek apakah crosshair mengenai blok, entitas, atau kosong (miss).
// - Client::start_use_item(): klik kanan sekali.
// Dilengkapi reset paket StartConfiguration/Login/Respawn, diagnosa raycast world, dan fallback gali blok solid.
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use azalea::core::game_type::GameMode;
use azalea::core::position::{BlockPos, ChunkPos};
use azalea::entity::dimensions::EntityDimensions;
use azalea::entity::{Attributes, EntityDataValue};
use azalea::local_player::WorldHolder;
use azalea::prelude::*;
use azalea::protocol::packets::game::ClientboundGamePacket;
use azalea::world::Chunk;
use azalea_inventory::components::{CustomModelData, ItemModel};
use azalea_inventory::ItemStack;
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

#[derive(Default)]
struct ChunkDiag {
    cfg: u32,
    login: u32,
    respawn: u32,
    pkt: u32,
    batch: u32,
    forget: u32,
    blk_upd: u32,
    srv_radius: Option<u32>,
    srv_center: Option<(i32, i32)>,
    dim_info: String,
    last_chunk: Option<(i32, i32, usize)>,
    last_parse: String,
    parse_err: bool,
    near_parsed: bool,
    parse_samples: u32,
    last_bu: Option<(i32, i32, i32)>,
    last_dim_history: Vec<String>,
}

static CHUNK_DIAG: Mutex<Option<ChunkDiag>> = Mutex::new(None);

struct TrackedEntity {
    kind: String,
    pos: (f64, f64, f64),
    item_desc: Option<String>,
    equip_desc: Option<String>,
}

static ENTITIES: Mutex<Option<HashMap<i32, TrackedEntity>>> = Mutex::new(None);

fn with_entities<R>(f: impl FnOnce(&mut HashMap<i32, TrackedEntity>) -> R) -> R {
    let mut g = ENTITIES.lock().unwrap();
    let m = g.get_or_insert_with(HashMap::new);
    f(m)
}

fn snake_kind(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    for (i, c) in raw.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn summarize_item(stack: &ItemStack) -> Option<String> {
    let ItemStack::Present(d) = stack else {
        return None;
    };
    let kind_raw = stack.kind().to_string();
    let kind = kind_raw.strip_prefix("minecraft:").unwrap_or(&kind_raw);
    let mut tags: Vec<String> = Vec::new();
    if let Some(m) = d.get_component::<ItemModel>() {
        let s = m.resource_location.to_string();
        tags.push(format!("model={s}"));
    }
    if let Some(cmd) = d.get_component::<CustomModelData>() {
        if !cmd.floats.is_empty() {
            let fs: Vec<String> = cmd.floats.iter().take(3).map(|v| {
                if (v.fract()).abs() < 1e-4 {
                    format!("{}", *v as i64)
                } else {
                    format!("{v:.2}")
                }
            }).collect();
            tags.push(format!("cmd=[{}]", fs.join(",")));
        }
        if !cmd.strings.is_empty() {
            let ss: Vec<String> = cmd.strings.iter().take(2).cloned().collect();
            tags.push(format!("str=[{}]", ss.join(",")));
        }
    }
    if tags.is_empty() {
        Some(kind.to_string())
    } else {
        Some(format!("{kind}({})", tags.join(",")))
    }
}

pub fn dump_entities(bot: &Client, radius: f64) {
    let pos = match bot.position() {
        Ok(p) => (p.x, p.y, p.z),
        Err(_) => {
            crate::log("ent: posisi bot belum siap");
            return;
        }
    };
    let r2 = radius * radius;
    let (total, near, kind_counts, item_counts, equip_counts, no_item_disp) = with_entities(|m| {
        let mut near = 0usize;
        let mut no_item_disp = 0usize;
        let mut kc: HashMap<String, usize> = HashMap::new();
        let mut ic: HashMap<String, usize> = HashMap::new();
        let mut ec: HashMap<String, usize> = HashMap::new();
        for e in m.values() {
            let dx = e.pos.0 - pos.0;
            let dy = e.pos.1 - pos.1;
            let dz = e.pos.2 - pos.2;
            if dx * dx + dy * dy + dz * dz <= r2 {
                near += 1;
                *kc.entry(e.kind.clone()).or_insert(0) += 1;
                if let Some(id) = &e.item_desc {
                    *ic.entry(format!("{}:{id}", e.kind)).or_insert(0) += 1;
                } else if matches!(e.kind.as_str(), "item_display" | "item" | "item_frame" | "glow_item_frame") {
                    no_item_disp += 1;
                }
                if let Some(eq) = &e.equip_desc {
                    *ec.entry(format!("{}:{eq}", e.kind)).or_insert(0) += 1;
                }
            }
        }
        (m.len(), near, kc, ic, ec, no_item_disp)
    });

    let top = |map: HashMap<String, usize>, limit: usize| -> String {
        let mut v: Vec<(String, usize)> = map.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v.into_iter()
            .take(limit)
            .map(|(k, c)| format!("{k}={c}"))
            .collect::<Vec<_>>()
            .join(", ")
    };

    crate::log(format!(
        "ent: pos=({:.1},{:.1},{:.1}) r={radius:.0}m | dekat={near} / total={total} (no_item={no_item_disp})",
        pos.0, pos.1, pos.2
    ));
    if !kind_counts.is_empty() {
        crate::log(format!("ent jenis: {}", top(kind_counts, 10)));
    }
    if !item_counts.is_empty() {
        crate::log(format!("ent item: {}", top(item_counts, 8)));
    }
    if !equip_counts.is_empty() {
        crate::log(format!("ent equip: {}", top(equip_counts, 8)));
    }
}

fn with_diag<R>(f: impl FnOnce(&mut ChunkDiag) -> R) -> R {
    let mut g = CHUNK_DIAG.lock().unwrap();
    let d = g.get_or_insert_with(ChunkDiag::default);
    f(d)
}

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

fn resolve_dim_info(bot: &Client, p: &azalea::protocol::packets::common::CommonPlayerSpawnInfo) -> String {
    let dim = p.dimension.to_string();
    let short_dim = dim.strip_prefix("minecraft:").unwrap_or(&dim);
    let extra = bot
        .world()
        .ok()
        .map(|w| {
            let wr = w.read();
            match p.dimension_type(&wr.registries) {
                Some((dt_id, d)) => {
                    let s = dt_id.to_string();
                    let short_dt = s.strip_prefix("minecraft:").unwrap_or(&s);
                    format!("{short_dt}:{}/{}", d.height, d.min_y)
                }
                None => "unresolved".into(),
            }
        })
        .unwrap_or_else(|| "noworld".into());
    format!("{short_dim}({extra})")
}

pub fn on_packet(bot: &Client, packet: &ClientboundGamePacket) {
    match packet {
        ClientboundGamePacket::StartConfiguration(_) => {
            reset_state();
            with_entities(|m| m.clear());
            with_diag(|d| {
                d.cfg += 1;
                d.last_parse.clear();
                d.parse_err = false;
                d.near_parsed = false;
                d.parse_samples = 0;
            });
        }
        ClientboundGamePacket::Login(p) => {
            reset_state();
            with_entities(|m| m.clear());
            let info = resolve_dim_info(bot, &p.common);
            with_diag(|d| {
                d.login += 1;
                d.srv_radius = Some(p.chunk_radius);
                d.dim_info = info.clone();
                if d.last_dim_history.len() < 4 {
                    d.last_dim_history.push(format!("L:{info}"));
                }
                d.last_parse.clear();
                d.parse_err = false;
                d.near_parsed = false;
                d.parse_samples = 0;
            });
        }
        ClientboundGamePacket::Respawn(p) => {
            reset_state();
            with_entities(|m| m.clear());
            let info = resolve_dim_info(bot, &p.common);
            with_diag(|d| {
                d.respawn += 1;
                d.dim_info = info.clone();
                if d.last_dim_history.len() < 4 {
                    d.last_dim_history.push(format!("R:{info}"));
                }
                d.last_parse.clear();
                d.parse_err = false;
                d.near_parsed = false;
                d.parse_samples = 0;
            });
        }
        ClientboundGamePacket::SetChunkCacheCenter(p) => {
            with_diag(|d| {
                d.srv_center = Some((p.x, p.z));
            });
        }
        ClientboundGamePacket::SetChunkCacheRadius(p) => {
            with_diag(|d| {
                d.srv_radius = Some(p.radius);
            });
        }
        ClientboundGamePacket::ChunkBatchFinished(_) => {
            with_diag(|d| {
                d.batch += 1;
            });
        }
        ClientboundGamePacket::ForgetLevelChunk(_) => {
            with_diag(|d| {
                d.forget += 1;
            });
        }
        ClientboundGamePacket::BlockUpdate(p) => {
            with_diag(|d| {
                d.blk_upd += 1;
                d.last_bu = Some((p.pos.x, p.pos.y, p.pos.z));
            });
        }
        ClientboundGamePacket::LevelChunkWithLight(p) => {
            let data_len = p.chunk_data.data.len();
            let pos_chunk = bot
                .position()
                .ok()
                .map(|pos| ((pos.x.floor() as i32) >> 4, (pos.z.floor() as i32) >> 4));
            let is_near = pos_chunk
                .map(|(px, pz)| (p.x - px).abs() <= 2 && (p.z - pz).abs() <= 2)
                .unwrap_or(false);
            let should_parse = with_diag(|d| {
                d.pkt += 1;
                d.last_chunk = Some((p.x, p.z, data_len));
                !d.parse_err && (d.parse_samples == 0 || (is_near && !d.near_parsed))
            });
            if should_parse {
                let wh_dims = bot.world().ok().map(|w| {
                    let wr = w.read();
                    (wr.chunks.height(), wr.chunks.min_y())
                });
                let parse_res = match wh_dims {
                    Some((h, min_y)) => {
                        let mut cur = Cursor::new(&p.chunk_data.data[..]);
                        match Chunk::read_with_dimension_height(&mut cur, h, min_y, &p.chunk_data.heightmaps) {
                            Ok(ch) => {
                                let rem = data_len.saturating_sub(cur.position() as usize);
                                (
                                    false,
                                    format!(
                                        "ok({},{},h={h},m={min_y},s={},hm={},rem={rem})",
                                        p.x,
                                        p.z,
                                        ch.sections.len(),
                                        p.chunk_data.heightmaps.len()
                                    ),
                                )
                            }
                            Err(e) => {
                                let msg = format!("{e:?}");
                                let short: String = msg.chars().take(120).collect();
                                (
                                    true,
                                    format!("ERR({},{},h={h},m={min_y},len={data_len}):{short}", p.x, p.z),
                                )
                            }
                        }
                    }
                    None => (false, format!("noworld({},{})", p.x, p.z)),
                };
                with_diag(|d| {
                    d.parse_samples += 1;
                    if is_near {
                        d.near_parsed = true;
                    }
                    if parse_res.0 || d.last_parse.is_empty() || is_near {
                        d.last_parse = parse_res.1;
                        if parse_res.0 {
                            d.parse_err = true;
                        }
                    }
                });
            }
        }
        ClientboundGamePacket::AddEntity(p) => {
            let kind = snake_kind(&format!("{:?}", p.entity_type));
            with_entities(|m| {
                if m.len() < 4096 || m.contains_key(&p.id.0) {
                    m.insert(
                        p.id.0,
                        TrackedEntity {
                            kind,
                            pos: (p.position.x, p.position.y, p.position.z),
                            item_desc: None,
                            equip_desc: None,
                        },
                    );
                }
            });
        }
        ClientboundGamePacket::RemoveEntities(p) => {
            with_entities(|m| {
                for eid in &p.entity_ids {
                    m.remove(&eid.0);
                }
            });
        }
        ClientboundGamePacket::SetEntityData(p) => {
            let mut found: Option<String> = None;
            for item in &p.packed_items.0 {
                if let EntityDataValue::ItemStack(st) = &item.value {
                    if let Some(desc) = summarize_item(st) {
                        found = Some(desc);
                        break;
                    }
                }
            }
            if let Some(desc) = found {
                with_entities(|m| {
                    if let Some(e) = m.get_mut(&p.id.0) {
                        e.item_desc = Some(desc);
                    }
                });
            }
        }
        ClientboundGamePacket::SetEquipment(p) => {
            let mut parts: Vec<String> = Vec::new();
            for (slot, st) in &p.slots.slots {
                if let Some(desc) = summarize_item(st) {
                    parts.push(format!("{slot:?}:{desc}"));
                    if parts.len() >= 2 {
                        break;
                    }
                }
            }
            if !parts.is_empty() {
                let eq = parts.join("+");
                with_entities(|m| {
                    if let Some(e) = m.get_mut(&p.entity_id.0) {
                        e.equip_desc = Some(eq);
                    }
                });
            }
        }
        _ => {}
    }
}

fn chunk_summary(bot: &Client) -> String {
    let here_cp = bot
        .position()
        .ok()
        .map(|pos| ChunkPos::new((pos.x.floor() as i32) >> 4, (pos.z.floor() as i32) >> 4));
    let world_state = bot
        .query_self::<&WorldHolder, _>(|wh| {
            let shared = wh.shared.read();
            let partial = wh.partial.read();
            let h = shared.chunks.height();
            let min_y = shared.chunks.min_y();
            let shared_n = shared.chunks.chunks().len();
            let vc = partial.chunks.view_center();
            let vr = partial.chunks.view_range();
            let partial_n = partial.chunks.chunks().filter(|c| c.is_some()).count();
            let here_info = here_cp
                .map(|cp| {
                    format!(
                        "({},{},in={},p={},s={})",
                        cp.x,
                        cp.z,
                        partial.chunks.in_range(&cp),
                        partial.chunks.has(&cp),
                        shared.chunks.get(&cp).is_some()
                    )
                })
                .unwrap_or_else(|| "?".into());
            let dts: Vec<String> = shared
                .registries
                .dimension_type
                .map
                .iter()
                .map(|(k, v)| {
                    let s = k.to_string();
                    let sn = s.strip_prefix("minecraft:").unwrap_or(&s);
                    format!("{sn}:{}/{}", v.height, v.min_y)
                })
                .collect();
            format!(
                "w=(h={h},m={min_y}) dts=[{}] partial=({},{},vr={vr},n={partial_n}) shared=(n={shared_n}) here={here_info}",
                dts.join(","),
                vc.x,
                vc.z
            )
        })
        .unwrap_or_else(|_| "wh=?".into());
    with_diag(|d| {
        let srv_r = d.srv_radius.map(|v| v.to_string()).unwrap_or_else(|| "?".into());
        let srv_c = d
            .srv_center
            .map(|(x, z)| format!("{x},{z}"))
            .unwrap_or_else(|| "?".into());
        let last_c = d
            .last_chunk
            .map(|(x, z, l)| format!("{x},{z},len={l}"))
            .unwrap_or_else(|| "none".into());
        let last_bu = d
            .last_bu
            .map(|(x, y, z)| format!("{x},{y},{z}"))
            .unwrap_or_else(|| "none".into());
        let parse = if d.last_parse.is_empty() {
            "none".into()
        } else {
            d.last_parse.clone()
        };
        let hist = if d.last_dim_history.is_empty() {
            d.dim_info.clone()
        } else {
            d.last_dim_history.join(",")
        };
        format!(
            "chunk: dim=[{hist}] {world_state} | ev(cfg={},log={},rsp={},pkt={},bat={},fgt={},bu={}) | srv(r={srv_r},c={srv_c}) bu_last={last_bu} last=({last_c}) parse={parse}",
            d.cfg, d.login, d.respawn, d.pkt, d.batch, d.forget, d.blk_upd
        )
    })
}

fn dir_values(bot: &Client) -> Option<(f32, f32)> {
    bot.direction().ok().map(|d| (d.y_rot(), d.x_rot()))
}

fn dir_label(bot: &Client) -> String {
    dir_values(bot)
        .map(|(y, x)| format!("{y:.1},{x:.1}"))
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

struct RayProbe {
    summary: String,
    first_solid: Option<(BlockPos, String)>,
    all_unloaded: bool,
}

fn short_block_name(state: azalea::block::BlockState) -> String {
    let s = format!("{:?}", state.as_block_kind()).to_lowercase();
    s
}

fn probe_look_ray(bot: &Client) -> Option<RayProbe> {
    let pos = bot.position().ok()?;
    let (yaw, pitch) = dir_values(bot)?;
    let world_arc = bot.world().ok()?;
    let world = world_arc.read();
    let eye_h = bot
        .component::<EntityDimensions>()
        .ok()
        .map(|d| d.eye_height as f64)
        .unwrap_or(1.62);
    let range = bot
        .component::<Attributes>()
        .ok()
        .map(|a| a.block_interaction_range.calculate())
        .unwrap_or(4.5)
        .clamp(1.0, 6.0);

    let y_rad = (-yaw as f64).to_radians();
    let x_rad = (pitch as f64).to_radians();
    let dx = y_rad.sin() * x_rad.cos();
    let dy = -x_rad.sin();
    let dz = y_rad.cos() * x_rad.cos();

    let eye_x = pos.x;
    let eye_y = pos.y + eye_h;
    let eye_z = pos.z;

    let mut samples: Vec<String> = Vec::new();
    let mut last_bp: Option<BlockPos> = None;
    let mut first_solid: Option<(BlockPos, String)> = None;

    let steps = (range / 0.25).ceil() as i32;
    for i in 1..=steps {
        let dist = (i as f64) * 0.25;
        if dist > range {
            break;
        }
        let bp = BlockPos::new(
            (eye_x + dx * dist).floor() as i32,
            (eye_y + dy * dist).floor() as i32,
            (eye_z + dz * dist).floor() as i32,
        );
        if last_bp == Some(bp) {
            continue;
        }
        last_bp = Some(bp);
        match world.get_block_state(bp) {
            Some(st) => {
                let nm = short_block_name(st);
                let is_fluid = nm == "water" || nm == "lava";
                if samples.len() < 5 {
                    samples.push(format!("{dist:.2}m={nm}"));
                }
                if first_solid.is_none() && !st.is_air() && !is_fluid && nm != "cave_air" && nm != "void_air" {
                    first_solid = Some((bp, nm));
                    break;
                }
            }
            None => {
                if samples.len() < 5 {
                    samples.push(format!("{dist:.2}m=unloaded"));
                }
            }
        }
    }

    // Cek juga tepat di depan posisi kaki (y+0.5) & dada/mata (y+1.5) pada jarak 1m (tanpa pitch)
    let hx = y_rad.sin();
    let hz = y_rad.cos();
    let feet_bp = BlockPos::new(
        (pos.x + hx).floor() as i32,
        (pos.y + 0.5).floor() as i32,
        (pos.z + hz).floor() as i32,
    );
    let head_bp = BlockPos::new(
        (pos.x + hx).floor() as i32,
        (pos.y + 1.5).floor() as i32,
        (pos.z + hz).floor() as i32,
    );
    let feet_nm = world
        .get_block_state(feet_bp)
        .map(short_block_name)
        .unwrap_or_else(|| "unloaded".into());
    let head_nm = world
        .get_block_state(head_bp)
        .map(short_block_name)
        .unwrap_or_else(|| "unloaded".into());

    let summary = format!(
        "pos=({:.1},{:.1},{:.1}) eye={eye_h:.2} range={range:.1} ray=[{}] depan=(kaki:{feet_nm},kepala:{head_nm})",
        pos.x,
        pos.y,
        pos.z,
        samples.join(",")
    );
    let all_unloaded = !samples.is_empty()
        && samples.iter().all(|s| s.ends_with("=unloaded"))
        && feet_nm == "unloaded"
        && head_nm == "unloaded";
    Some(RayProbe { summary, first_solid, all_unloaded })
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
            if matches!(target, TargetInfo::Miss) {
                let probe = probe_look_ray(bot);
                let extra = probe
                    .as_ref()
                    .map(|r| format!(" | {}", r.summary))
                    .unwrap_or_default();
                crate::log(format!(
                    "klik kiri: aktif | mode={} | arah={dir} | target=miss{extra}",
                    mode_label(mode)
                ));
                if probe.as_ref().map(|r| r.all_unloaded).unwrap_or(true) {
                    crate::log(chunk_summary(bot));
                }
            } else {
                crate::log(format!(
                    "klik kiri: aktif | mode={} | arah={dir} | target={}",
                    mode_label(mode),
                    target_label(&target)
                ));
            }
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
                                "klik kiri: pemicu ulang gali blok ({},{},{}) | mode={} | arah={dir}",
                                p.x, p.y, p.z, mode_label(mode)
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
                        if let Some(probe) = probe_look_ray(bot) {
                            if let Some((bp, nm)) = probe.first_solid {
                                if idle >= 8 && diag_due(&LAST_NUDGE, 3000) {
                                    bot.start_mining(bp);
                                    crate::log(format!(
                                        "klik kiri: fallback gali {nm} ({},{},{}) [hit_result miss]",
                                        bp.x, bp.y, bp.z
                                    ));
                                }
                            } else if idle >= 20 && diag_due(&LAST_DIAG, 6000) {
                                let dir = dir_label(bot);
                                crate::log(format!(
                                    "klik kiri: miss arah={dir} | {}",
                                    probe.summary
                                ));
                                if probe.all_unloaded {
                                    crate::log(chunk_summary(bot));
                                }
                            }
                        } else if idle >= 20 && diag_due(&LAST_DIAG, 6000) {
                            let dir = dir_label(bot);
                            crate::log(format!(
                                "klik kiri: tidak ada blok terjangkau di arah {dir}"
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
