//! The tech tree: what each keep level unlocks. Worked out from the game's own rules (each
//! building's required keep level, the keep's upgrade costs), so it can't drift from them.

use crate::buildings::BuildingKind;
use crate::controls::Tool;
use crate::controls::cost_text;

/// One level of the keep and what it brings.
#[derive(Debug, Clone, PartialEq)]
pub struct Tier {
    pub level: u8,
    pub name: &'static str,
    /// What reaching it is about.
    pub summary: &'static str,
    /// What upgrading the keep to this level costs (`None` for the first level).
    pub cost: Option<String>,
    pub unlocks: Vec<Unlock>,
}

/// Something a tier unlocks.
#[derive(Debug, Clone, PartialEq)]
pub struct Unlock {
    /// By name (`crates/web/icons.svg`).
    pub icon: &'static str,
    pub name: String,
    /// Its cost and what it does.
    pub detail: String,
    /// "Work", "Construction", "Economy", "Defense" or "Units".
    pub group: &'static str,
}

/// Every level of the keep, in order, with its unlocks.
pub fn tiers(book: &crate::rules::RuleBook) -> Vec<Tier> {
    let names = [(1, "Founding", "The keep: workers, digging, walls, farms, camps and bolt turrets"), (2, "Electricity", ""), (3, "Logistics", ""), (4, "Industry", "")];
    names
        .iter()
        .map(|&(level, name, summary)| {
            let up = crate::keep::upgrade_to(level);
            let mut unlocks: Vec<Unlock> = Tool::ALL
                .iter()
                .filter(|t| tool_level(**t) == level && **t != Tool::Select)
                .map(|&t| Unlock { icon: t.icon(), name: t.name().to_string(), detail: tool_detail(t, book), group: t.group() })
                .collect();
            if level == 1 {
                for (icon, name, cost, what) in [
                    ("worker", "Workers", crate::workers::train_cost(), "Trained at the keep; gather, haul, dig and build"),
                    ("soldier", "Soldiers", crate::military::recruit_cost(), "Recruited at the keep; fight, or defend a spot"),
                    ("archer", "Archers", crate::military::archer_cost(), "Recruited at the keep; shoot from range, frail up close"),
                ] {
                    unlocks.push(Unlock { icon, name: name.to_string(), detail: format!("{} · {what}", cost_text(&cost)), group: "Units" });
                }
            }
            if level == crate::keep::LOGISTICS_LEVEL {
                for (icon, name, cost, what) in [
                    ("cart", "Carts", crate::transport::cart_cost(), "Built at a cart depot; haul 40 goods a trip"),
                    ("boat", "Boats", crate::transport::boat_cost(), "Built at a dock; ferry 200 goods along the rivers"),
                ] {
                    unlocks.push(Unlock { icon, name: name.to_string(), detail: format!("{} · {what}", cost_text(&cost)), group: "Units" });
                }
                unlocks.push(Unlock {
                    icon: "route",
                    name: "Supply routes".into(),
                    detail: "From a pallet, dock, camp or town center's card: pick goods and how much to keep at the far end; carts ferry them (boats, dock to dock)".into(),
                    group: "Economy",
                });
            }
            if level == crate::buildings::BuildingKind::UPGRADE_LEVEL {
                use crate::buildings::BuildingKind;
                for kind in [BuildingKind::House, BuildingKind::Windmill] {
                    let cost = kind.upgrade_cost().unwrap_or_default();
                    unlocks.push(Unlock { icon: kind.icon(), name: format!("{} upgrade", kind.name()), detail: format!("{} · {} (from its card)", cost_text(&cost), kind.upgrade_effect()), group: "Construction" });
                }
            }
            if level == crate::keep::INDUSTRY_LEVEL {
                let (cart, tracks) = (crate::markets::trade_cart_cost(), crate::workshop::Upgrade::Damage.cost(crate::workshop::Upgrade::MAX_LEVEL));
                unlocks.push(Unlock { icon: "bars", name: "Metal bars".into(), detail: "Forged at a blacksmith from iron and wood; for blast turrets, top upgrades and trade".into(), group: "Economy" });
                unlocks.push(Unlock { icon: "trade-cart", name: "Trade carts".into(), detail: format!("{} · Sent from a trading post to a neutral market; bring gold home every trip", cost_text(&cart)), group: "Units" });
                unlocks.push(Unlock { icon: "workshop", name: "Turret upgrades 4–5".into(), detail: format!("Up to {} per track, at the workshop", cost_text(&tracks)), group: "Defense" });
            }
            Tier { level, name, summary: up.as_ref().map_or(summary, |(_, s)| s), cost: up.as_ref().map(|(c, _)| cost_text(c)), unlocks }
        })
        .collect()
}

/// Keep level a tool needs.
fn tool_level(t: Tool) -> u8 {
    match t {
        Tool::Building(k) => k.keep_level(),
        _ => 1,
    }
}

fn tool_detail(t: Tool, book: &crate::rules::RuleBook) -> String {
    match t {
        Tool::Building(BuildingKind::Turret(k)) => {
            let s = book.turret(k);
            format!("{} · {} · range {:.0}", cost_text(&book.cost(BuildingKind::Turret(k))), BuildingKind::Turret(k).description(), s.range)
        }
        Tool::Building(k) => format!("{} · {}", cost_text(&book.cost(k)), k.description()),
        t => t.hint().to_string(),
    }
}
