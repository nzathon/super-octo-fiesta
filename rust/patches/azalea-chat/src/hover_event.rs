use serde::Serialize;
#[cfg(feature = "simdnbt")]
use simdnbt::{DeserializeError, FromNbtTag, owned::NbtCompound};

use crate::FormattedText;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ShowItemInfo {
    pub id: String,
    pub count: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<Box<FormattedText>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lore: Vec<FormattedText>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub enchantments: Vec<(String, i32)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rarity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub damage: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_damage: Option<i32>,
    pub comp_count: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "action")]
pub enum HoverEvent {
    ShowText {
        value: Box<FormattedText>,
    },
    ShowItem {
        item: ShowItemInfo,
    },
    ShowEntity {
        id: i32,
        // uuid: Uuid,
        name: Box<FormattedText>,
    },
}

#[cfg(feature = "simdnbt")]
fn parse_lore_tag(tag: simdnbt::borrow::NbtTag) -> Vec<FormattedText> {
    let mut out = Vec::new();
    if let Some(list) = tag.list() {
        if !list.empty() {
            if let Some(items) = list.compounds() {
                for item in items {
                    if let Some(ft) = FormattedText::from_nbt_compound(item) {
                        out.push(ft);
                    }
                }
            } else if let Some(items) = list.strings() {
                for s in items {
                    out.push(FormattedText::from(*s));
                }
            } else if let Some(items) = list.lists() {
                for sub in items {
                    if let Some(ft) = FormattedText::from_nbt_list(sub) {
                        out.push(ft);
                    }
                }
            }
        }
    } else if let Some(ft) = FormattedText::from_nbt_tag(tag) {
        out.push(ft);
    }
    out
}

#[cfg(feature = "simdnbt")]
fn collect_enchant_entries(c: &simdnbt::borrow::NbtCompound, out: &mut Vec<(String, i32)>) {
    for (k, v) in c.iter() {
        let lvl = v
            .int()
            .or_else(|| v.short().map(|s| s as i32))
            .or_else(|| v.byte().map(|b| b as i32));
        if let Some(l) = lvl {
            if l > 0 {
                out.push((k.to_string(), l));
            }
        }
    }
}

#[cfg(feature = "simdnbt")]
fn parse_enchants_compound(ench: &simdnbt::borrow::NbtCompound) -> Vec<(String, i32)> {
    let mut out = Vec::new();
    if let Some(levels) = ench.compound("levels") {
        collect_enchant_entries(&levels, &mut out);
    } else {
        collect_enchant_entries(ench, &mut out);
    }
    out
}

#[cfg(feature = "simdnbt")]
fn parse_show_item(compound: &simdnbt::borrow::NbtCompound) -> Option<ShowItemInfo> {
    let id = compound.string("id")?.to_string();
    if id.is_empty() {
        return None;
    }
    let count = compound
        .int("count")
        .or_else(|| compound.byte("count").map(|b| b as i32))
        .unwrap_or(1)
        .max(1);

    let mut name: Option<Box<FormattedText>> = None;
    let mut lore: Vec<FormattedText> = Vec::new();
    let mut enchantments: Vec<(String, i32)> = Vec::new();
    let mut rarity: Option<String> = None;
    let mut damage: Option<i32> = None;
    let mut max_damage: Option<i32> = None;
    let mut comp_count: usize = 0;

    if let Some(comps) = compound.compound("components") {
        comp_count = comps.iter().count();
        if let Some(cn) = comps
            .get("minecraft:custom_name")
            .or_else(|| comps.get("custom_name"))
        {
            name = FormattedText::from_nbt_tag(cn).map(Box::new);
        }
        if name.is_none() {
            if let Some(in_tag) = comps
                .get("minecraft:item_name")
                .or_else(|| comps.get("item_name"))
            {
                name = FormattedText::from_nbt_tag(in_tag).map(Box::new);
            }
        }
        if let Some(lore_tag) = comps.get("minecraft:lore").or_else(|| comps.get("lore")) {
            lore = parse_lore_tag(lore_tag);
        }
        if let Some(ench_tag) = comps
            .get("minecraft:enchantments")
            .or_else(|| comps.get("enchantments"))
        {
            if let Some(ench_c) = ench_tag.compound() {
                enchantments.extend(parse_enchants_compound(&ench_c));
            }
        }
        if let Some(stored_tag) = comps
            .get("minecraft:stored_enchantments")
            .or_else(|| comps.get("stored_enchantments"))
        {
            if let Some(stored_c) = stored_tag.compound() {
                enchantments.extend(parse_enchants_compound(&stored_c));
            }
        }
        if let Some(rar_tag) = comps
            .get("minecraft:rarity")
            .or_else(|| comps.get("rarity"))
        {
            if let Some(s) = rar_tag.string() {
                rarity = Some(s.to_string());
            }
        }
        if let Some(dmg_tag) = comps
            .get("minecraft:damage")
            .or_else(|| comps.get("damage"))
        {
            damage = dmg_tag.int();
        }
        if let Some(mdmg_tag) = comps
            .get("minecraft:max_damage")
            .or_else(|| comps.get("max_damage"))
        {
            max_damage = mdmg_tag.int();
        }
    } else if let Some(tag_c) = compound.compound("tag") {
        comp_count = tag_c.iter().count();
    }

    Some(ShowItemInfo {
        id,
        count,
        name,
        lore,
        enchantments,
        rarity,
        damage,
        max_damage,
        comp_count,
    })
}

#[cfg(feature = "simdnbt")]
impl simdnbt::Serialize for HoverEvent {
    fn to_compound(self) -> NbtCompound {
        let mut compound = NbtCompound::new();
        let mut action = |s: &str| {
            compound.insert("action", s);
        };
        match self {
            HoverEvent::ShowText { value } => {
                action("show_text");
                compound.insert("value", value.to_compound());
            }
            HoverEvent::ShowItem { item } => {
                action("show_item");
                compound.insert("id", item.id);
                if item.count > 1 {
                    compound.insert("count", item.count);
                }
            }
            HoverEvent::ShowEntity { id, name } => {
                action("show_entity");
                compound.insert("id", id);
                // compound.insert("uuid", uuid.to_string());
                compound.insert("name", name.to_compound());
            }
        }
        compound
    }
}

#[cfg(feature = "simdnbt")]
impl simdnbt::Deserialize for HoverEvent {
    fn from_compound(
        compound: simdnbt::borrow::NbtCompound,
    ) -> Result<Self, DeserializeError> {
        let action = compound
            .string("action")
            .ok_or(DeserializeError::MissingField)?
            .to_string();
        match action.as_str() {
            "show_text" => {
                let tag = compound
                    .get("value")
                    .or_else(|| compound.get("contents"))
                    .ok_or(DeserializeError::MissingField)?;
                let ft = FormattedText::from_nbt_tag(tag).ok_or(DeserializeError::MissingField)?;
                Ok(HoverEvent::ShowText {
                    value: Box::new(ft),
                })
            }
            "show_item" => {
                let parsed = if let Some(contents) = compound.compound("contents") {
                    parse_show_item(&contents)
                } else {
                    parse_show_item(&compound)
                };
                match parsed {
                    Some(item) => Ok(HoverEvent::ShowItem { item }),
                    None => Err(DeserializeError::MissingField),
                }
            }
            _ => Err(DeserializeError::MismatchedFieldType(action)),
        }
    }
}
