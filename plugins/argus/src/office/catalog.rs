//! What the shop sells, the offices a run moves through, and the funding rounds.
//! Ported from Agent Office's `shop.js` and `levels.js` (MIT, Stefan Dirkse).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Goes on one desk; its bonus raises that desk's income.
    Desk,
    /// Stands on the open floor; its bonus raises every desk's income.
    Floor,
    /// Hangs on the back wall.
    Wall,
}

#[derive(Clone, Copy, Debug)]
pub struct Item {
    pub id: &'static str,
    pub name: &'static str,
    pub price: f64,
    /// Paid in ◆ credits instead of cash.
    pub credits: bool,
    pub bonus: f64,
    /// How many one desk holds, or how many the office can own.
    pub max: u32,
    pub kind: Kind,
    pub about: &'static str,
    pub effect: &'static str,
}

const fn item(
    id: &'static str,
    name: &'static str,
    price: f64,
    kind: Kind,
    about: &'static str,
) -> Item {
    Item {
        id,
        name,
        price,
        credits: false,
        bonus: 0.0,
        max: 1,
        kind,
        about,
        effect: "",
    }
}

const fn max(mut item: Item, max: u32) -> Item {
    item.max = max;
    item
}

const fn credits(mut item: Item) -> Item {
    item.credits = true;
    item
}

const fn bonus(mut item: Item, bonus: f64, effect: &'static str) -> Item {
    item.bonus = bonus;
    item.effect = effect;
    item
}

pub const DESK_ITEMS: &[Item] = &[
    item("mug", "Mug", 3.0, Kind::Desk, "Coffee within reach."),
    item("plant", "Desk plant", 5.0, Kind::Desk, "A bit of green."),
    item(
        "lamp",
        "Desk lamp",
        8.0,
        Kind::Desk,
        "Lights up while they work.",
    ),
    bonus(
        item(
            "chair",
            "Ergonomic chair",
            25.0,
            Kind::Desk,
            "Built for long sessions.",
        ),
        0.05,
        "+5% income from this desk.",
    ),
    max(
        bonus(
            item(
                "monitor",
                "Extra monitor",
                50.0,
                Kind::Desk,
                "Up to 2 per desk.",
            ),
            0.10,
            "+10% income from this desk, each.",
        ),
        2,
    ),
    credits(item(
        "gold",
        "Gold laptop",
        25.0,
        Kind::Desk,
        "Pure status.",
    )),
];

pub const FLOOR_ITEMS: &[Item] = &[
    max(
        item("bigplant", "Plant", 5.0, Kind::Floor, "A big potted plant."),
        8,
    ),
    max(
        item(
            "floorlamp",
            "Floor lamp",
            10.0,
            Kind::Floor,
            "Warm light in a corner.",
        ),
        4,
    ),
    max(
        item("rug", "Rug", 20.0, Kind::Floor, "Something soft underfoot."),
        3,
    ),
    max(
        item(
            "bookshelf",
            "Bookshelf",
            25.0,
            Kind::Floor,
            "Docs nobody reads.",
        ),
        3,
    ),
    item(
        "cooler",
        "Water cooler",
        30.0,
        Kind::Floor,
        "Idle agents gather here to chat.",
    ),
    item(
        "whiteboard",
        "Whiteboard",
        40.0,
        Kind::Floor,
        "Idle agents gather to sketch ideas.",
    ),
    item(
        "sofa",
        "Sofa",
        60.0,
        Kind::Floor,
        "Idle agents sit down for a break.",
    ),
    max(
        item(
            "beanbag",
            "Bean bag",
            50.0,
            Kind::Floor,
            "A comfy seat for one idle agent.",
        ),
        4,
    ),
    max(
        bonus(
            item(
                "coffee",
                "Coffee machine",
                80.0,
                Kind::Floor,
                "A big bean-to-cup machine. Idle agents gather here.",
            ),
            0.05,
            "+5% income from every desk, each.",
        ),
        2,
    ),
    credits(item(
        "aquarium",
        "Aquarium",
        30.0,
        Kind::Floor,
        "Agents stop to watch the fish.",
    )),
    credits(item(
        "pingpong",
        "Ping-pong table",
        40.0,
        Kind::Floor,
        "Two idle agents play a match.",
    )),
    credits(item(
        "arcade",
        "Arcade machine",
        60.0,
        Kind::Floor,
        "An idle agent plays a round.",
    )),
];

pub const WALL_ITEMS: &[Item] = &[
    max(
        item(
            "clock",
            "Digital clock",
            15.0,
            Kind::Wall,
            "Shows the real time in red LED digits.",
        ),
        2,
    ),
    max(
        item(
            "art",
            "Wall art",
            20.0,
            Kind::Wall,
            "A framed print. Each one is different.",
        ),
        4,
    ),
];

#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub id: &'static str,
    /// "floor" or "wall".
    pub part: &'static str,
    pub style: &'static str,
    pub name: &'static str,
    pub price: f64,
}

const fn style(
    id: &'static str,
    part: &'static str,
    style: &'static str,
    name: &'static str,
    price: f64,
) -> Style {
    Style {
        id,
        part,
        style,
        name,
        price,
    }
}

pub const STYLES: &[Style] = &[
    style("floor-wood", "floor", "wood", "Wooden floor", 0.0),
    style("floor-carpet", "floor", "carpet", "Carpet", 25.0),
    style("floor-tiles", "floor", "tiles", "Tiles", 25.0),
    style(
        "floor-concrete",
        "floor",
        "concrete",
        "Polished concrete",
        25.0,
    ),
    style("wall-navy", "wall", "navy", "Navy walls", 0.0),
    style("wall-sage", "wall", "sage", "Sage walls", 25.0),
    style(
        "wall-terracotta",
        "wall",
        "terracotta",
        "Terracotta walls",
        25.0,
    ),
    style("wall-cream", "wall", "cream", "Cream walls", 25.0),
    style("wall-charcoal", "wall", "charcoal", "Charcoal walls", 25.0),
];

pub fn item_by_id(id: &str) -> Option<&'static Item> {
    DESK_ITEMS
        .iter()
        .chain(FLOOR_ITEMS)
        .chain(WALL_ITEMS)
        .find(|item| item.id == id)
}

pub fn style_by_id(id: &str) -> Option<&'static Style> {
    STYLES.iter().find(|style| style.id == id)
}

pub fn price_text(price: f64, credits: bool) -> String {
    if credits {
        format!("◆ {}", price as u64)
    } else {
        format!("${}", price as u64)
    }
}

// ---------- growth ----------

pub struct Level {
    pub name: &'static str,
    pub about: &'static str,
    /// Room depth in pixel rows (two to a terminal row).
    pub depth: i32,
    pub garage: bool,
}

pub const LEVELS: &[Level] = &[
    Level {
        name: "Garage",
        about: "Where every great company starts.",
        depth: 48,
        garage: true,
    },
    Level {
        name: "Loft",
        about: "A loft of your own, with big windows and room to breathe.",
        depth: 64,
        garage: false,
    },
    Level {
        name: "Office floor",
        about: "A whole floor: space for a proper lounge.",
        depth: 80,
        garage: false,
    },
    Level {
        name: "Penthouse",
        about: "The top floor. Investors are calling.",
        depth: 96,
        garage: false,
    },
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Goal {
    /// Earn this much cash in the current run.
    Earned(f64),
    /// Own this many pieces of floor furniture.
    FloorPieces(u32),
    /// Give this many desks a bonus upgrade.
    UpgradedDesks(u32),
    /// Have this many agents working at the same time.
    WorkingAtOnce(u32),
}

impl Goal {
    pub fn label(self) -> String {
        match self {
            Goal::Earned(amount) => format!("Earn {} in this office run", whole_money(amount)),
            Goal::FloorPieces(n) => format!("Own {n} pieces of floor furniture"),
            Goal::UpgradedDesks(n) => format!("Give {n} desks a bonus upgrade"),
            Goal::WorkingAtOnce(n) => format!("Have {n} agents working at once"),
        }
    }
}

/// Money goals grow by this much per round raised.
pub const GOAL_SCALE: f64 = 1.8;

/// Rounds to two significant digits, like 270 or 1,600.
fn tidy(x: f64) -> f64 {
    let magnitude = 10f64.powi((x.log10().floor() as i32 - 1).max(0));
    (x / magnitude).round() * magnitude
}

fn scaled(base: f64, rounds: u32) -> f64 {
    tidy(base * GOAL_SCALE.powi(rounds as i32))
}

/// What moving into office `level` needs, with `rounds` raised so far.
pub fn level_goals(level: usize, rounds: u32) -> Vec<Goal> {
    match level {
        1 => vec![
            Goal::Earned(scaled(150.0, rounds)),
            Goal::FloorPieces(3 + rounds),
        ],
        2 => vec![
            Goal::Earned(scaled(500.0, rounds)),
            Goal::UpgradedDesks((4 + rounds).min(8)),
        ],
        3 => vec![
            Goal::Earned(scaled(1500.0, rounds)),
            Goal::WorkingAtOnce((4 + rounds / 2).min(6)),
        ],
        _ => Vec::new(),
    }
}

/// What raising the next round needs, from the last office.
pub fn round_goals(rounds: u32) -> Vec<Goal> {
    vec![Goal::Earned(scaled(3000.0, rounds))]
}

pub const ROUNDS: &[&str] = &[
    "Seed", "Series A", "Series B", "Series C", "Series D", "IPO",
];

pub struct Achievement {
    pub icon: &'static str,
    pub title: &'static str,
    pub about: &'static str,
}

pub const ACHIEVEMENTS: &[Achievement] = &[
    Achievement {
        icon: "🌱",
        title: "Seed money",
        about: "Someone believed in the garage.",
    },
    Achievement {
        icon: "🚀",
        title: "Series A",
        about: "A real product, real customers, real investors.",
    },
    Achievement {
        icon: "📈",
        title: "Series B",
        about: "Growth is no longer a hope but a plan.",
    },
    Achievement {
        icon: "🏢",
        title: "Series C",
        about: "The company has outgrown its founders' couch.",
    },
    Achievement {
        icon: "🦄",
        title: "Series D",
        about: "A unicorn, at least on paper.",
    },
    Achievement {
        icon: "🔔",
        title: "IPO",
        about: "You rang the bell. The agents are public now.",
    },
];

/// Each round raised adds this much income, for good.
pub const ROUND_BONUS: f64 = 0.5;

pub fn multiplier_for(rounds: u32) -> f64 {
    1.0 + ROUND_BONUS * rounds as f64
}

pub fn stage_name(rounds: u32) -> &'static str {
    match rounds {
        0 => "Bootstrapped",
        n => ROUNDS[(n as usize - 1).min(ROUNDS.len() - 1)],
    }
}

// ---------- money ----------

/// `$1,234.56`, or `$1.23M` from a million up.
pub fn money(amount: f64) -> String {
    if amount >= 1e6 {
        return format!("${:.2}M", amount / 1e6);
    }
    let cents = (amount.max(0.0) * 100.0).round() as u64;
    format!("${}.{:02}", group(cents / 100), cents % 100)
}

/// `$1,500`: goals are whole dollars.
pub fn whole_money(amount: f64) -> String {
    format!("${}", group(amount.round().max(0.0) as u64))
}

fn group(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goals_grow_by_round_and_stay_tidy() {
        assert_eq!(
            level_goals(1, 0),
            vec![Goal::Earned(150.0), Goal::FloorPieces(3)]
        );
        assert_eq!(
            level_goals(1, 1),
            vec![Goal::Earned(270.0), Goal::FloorPieces(4)]
        );
        assert_eq!(level_goals(2, 9)[1], Goal::UpgradedDesks(8));
        assert_eq!(level_goals(3, 3)[1], Goal::WorkingAtOnce(5));
        assert_eq!(round_goals(1), vec![Goal::Earned(5400.0)]);
        assert_eq!(round_goals(2), vec![Goal::Earned(9700.0)]);
    }

    #[test]
    fn money_groups_thousands() {
        assert_eq!(money(1234.567), "$1,234.57");
        assert_eq!(money(0.004), "$0.00");
        assert_eq!(money(2_500_000.0), "$2.50M");
        assert_eq!(whole_money(1500.0), "$1,500");
    }

    #[test]
    fn stages_name_the_last_round() {
        assert_eq!(stage_name(0), "Bootstrapped");
        assert_eq!(stage_name(2), "Series A");
        assert_eq!(multiplier_for(2), 2.0);
    }
}
