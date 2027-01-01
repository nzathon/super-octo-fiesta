// Modul Entity Inspector: melacak entity di sekitar bot (jenis, item, item_model, custom_model_data)
// dan menampilkannya di tab WebView dinamis "Entity" tanpa perlu mengetik command di chat.

use std::collections::HashMap;
use std::sync::Mutex;

use azalea::entity::EntityDataValue;
use azalea::prelude::*;
use azalea::protocol::packets::game::ClientboundGamePacket;
use azalea_inventory::components::{CustomModelData, ItemModel};
use azalea_inventory::ItemStack;
use serde_json::{json, Value};

use super::Def;

pub const ID: &str = "entities";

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

pub fn def() -> Def {
    Def {
        id: ID,
        title: "Entity Inspector",
        desc: "Menambahkan tab Entity untuk melihat jumlah & jenis entity di sekitar bot (termasuk item_model dan custom_model_data). Aman, tidak mengirim perintah apa pun ke server.",
        enabled: true,
        settings: vec![],
    }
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
        tags.push(format!("model={}", m.resource_location));
    }
    if let Some(cmd) = d.get_component::<CustomModelData>() {
        if !cmd.floats.is_empty() {
            let fs: Vec<String> = cmd
                .floats
                .iter()
                .take(4)
                .map(|v| {
                    if v.fract().abs() < 1e-4 {
                        format!("{}", *v as i64)
                    } else {
                        format!("{v:.2}")
                    }
                })
                .collect();
            tags.push(format!("cmd=[{}]", fs.join(",")));
        }
        if !cmd.strings.is_empty() {
            let ss: Vec<String> = cmd.strings.iter().take(3).cloned().collect();
            tags.push(format!("str=[{}]", ss.join(",")));
        }
    }
    if tags.is_empty() {
        Some(kind.to_string())
    } else {
        Some(format!("{kind}({})", tags.join(",")))
    }
}

pub fn on_packet(packet: &ClientboundGamePacket) {
    match packet {
        ClientboundGamePacket::StartConfiguration(_)
        | ClientboundGamePacket::Login(_)
        | ClientboundGamePacket::Respawn(_) => {
            with_entities(|m| m.clear());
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

fn sorted_top(map: HashMap<String, usize>, limit: usize) -> Vec<(String, usize)> {
    let mut v: Vec<(String, usize)> = map.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v.truncate(limit);
    v
}

pub fn emit_snapshot(bot: &Client, radius: f64) {
    let r = radius.clamp(2.0, 128.0);
    let r2 = r * r;
    let pos = bot.position().ok().map(|p| (p.x, p.y, p.z));
    let (total, near, no_item, kind_map, item_map, equip_map) = with_entities(|m| {
        let mut near = 0usize;
        let mut no_item = 0usize;
        let mut kc: HashMap<String, usize> = HashMap::new();
        let mut ic: HashMap<String, usize> = HashMap::new();
        let mut ec: HashMap<String, usize> = HashMap::new();
        for e in m.values() {
            let in_range = match pos {
                Some((px, py, pz)) => {
                    let dx = e.pos.0 - px;
                    let dy = e.pos.1 - py;
                    let dz = e.pos.2 - pz;
                    dx * dx + dy * dy + dz * dz <= r2
                }
                None => false,
            };
            if in_range {
                near += 1;
                *kc.entry(e.kind.clone()).or_insert(0) += 1;
                if let Some(id) = &e.item_desc {
                    *ic.entry(format!("{}|{id}", e.kind)).or_insert(0) += 1;
                } else if matches!(
                    e.kind.as_str(),
                    "item_display" | "item" | "item_frame" | "glow_item_frame"
                ) {
                    no_item += 1;
                }
                if let Some(eq) = &e.equip_desc {
                    *ec.entry(format!("{}|{eq}", e.kind)).or_insert(0) += 1;
                }
            }
        }
        (m.len(), near, no_item, kc, ic, ec)
    });

    let kinds = sorted_top(kind_map, 15);
    let items = sorted_top(item_map, 15);
    let equips = sorted_top(equip_map, 15);

    let mut report_lines: Vec<String> = Vec::new();
    match pos {
        Some((px, py, pz)) => {
            report_lines.push(format!(
                "ent: pos=({px:.1},{py:.1},{pz:.1}) r={r:.0}m | dekat={near} / total={total} (no_item={no_item})"
            ));
        }
        None => {
            report_lines.push(format!("ent: pos=belum_siap r={r:.0}m | total={total}"));
        }
    }
    if !kinds.is_empty() {
        let s: Vec<String> = kinds.iter().map(|(k, c)| format!("{k}={c}")).collect();
        report_lines.push(format!("jenis: {}", s.join(", ")));
    }
    if !items.is_empty() {
        let s: Vec<String> = items
            .iter()
            .map(|(k, c)| format!("{}={c}", k.replace('|', ":")))
            .collect();
        report_lines.push(format!("item: {}", s.join(", ")));
    }
    if !equips.is_empty() {
        let s: Vec<String> = equips
            .iter()
            .map(|(k, c)| format!("{}={c}", k.replace('|', ":")))
            .collect();
        report_lines.push(format!("equip: {}", s.join(", ")));
    }

    let kinds_json: Vec<Value> = kinds
        .iter()
        .map(|(k, c)| json!({ "name": k, "count": c }))
        .collect();
    let items_json: Vec<Value> = items
        .iter()
        .map(|(k, c)| {
            let mut sp = k.splitn(2, '|');
            json!({
                "entity": sp.next().unwrap_or(""),
                "item": sp.next().unwrap_or(""),
                "count": c
            })
        })
        .collect();
    let equips_json: Vec<Value> = equips
        .iter()
        .map(|(k, c)| {
            let mut sp = k.splitn(2, '|');
            json!({
                "entity": sp.next().unwrap_or(""),
                "equip": sp.next().unwrap_or(""),
                "count": c
            })
        })
        .collect();

    let pos_json = match pos {
        Some((px, py, pz)) => json!({ "x": px, "y": py, "z": pz }),
        None => Value::Null,
    };

    crate::web_emit(
        ID,
        "snapshot",
        false,
        json!({
            "type": "snapshot",
            "ready": pos.is_some(),
            "pos": pos_json,
            "radius": r,
            "total": total,
            "near": near,
            "no_item": no_item,
            "kinds": kinds_json,
            "items": items_json,
            "equips": equips_json,
            "report": report_lines.join("\n"),
        }),
    );
}

pub async fn dispatch_web(bot: &Client, action: &str, payload: &Value) {
    let radius = payload["radius"].as_f64().unwrap_or(20.0);
    match action {
        "refresh" | "scan" => emit_snapshot(bot, radius),
        _ => {}
    }
}
