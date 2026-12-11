//! The office's economy: cash, desks and their upgrades, furniture, offices
//! and funding rounds, and saving it all.
//!
//! Cash: every working agent earns `BASE_RATE` dollars a second, times
//! (1 + its desk's bonus + the floor bonus), times the funding multiplier.
//! Credits (◆): what agents' usage would have cost at API list prices since
//! the game first ran (see `credits.rs`), less what was spent in the shop.

use crate::office::agent::{Agent, Status};
use crate::office::catalog::{self, Goal, Item, Kind, LEVELS, ROUNDS};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

pub const BASE_RATE: f64 = 0.01;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Piece {
    pub uid: u64,
    pub item: String,
    /// Top-left corner in room pixels.
    pub x: i32,
    pub y: i32,
    pub placed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct OfficeLook {
    pub floor: String,
    pub wall: String,
    pub owned: Vec<String>,
}

impl Default for OfficeLook {
    fn default() -> Self {
        OfficeLook {
            floor: "wood".into(),
            wall: "navy".into(),
            owned: vec!["floor-wood".into(), "wall-navy".into()],
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Run {
    pub earned: f64,
    pub peak_working: u32,
    pub started_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct History {
    pub at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earned: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Company {
    pub level: usize,
    pub rounds: u32,
    pub run: Run,
    pub history: Vec<History>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct State {
    pub version: u32,
    pub cash: f64,
    pub lifetime: f64,
    /// Unix milliseconds of the last payout.
    pub last_tick: i64,
    pub started_at: i64,
    /// Cash earned per agent pane, while it lives.
    pub by_agent: HashMap<String, f64>,
    /// Desk upgrades: desk index → item id → count.
    pub desk_items: BTreeMap<usize, BTreeMap<String, u32>>,
    /// Which desk each agent pane sits at.
    pub desks: HashMap<String, usize>,
    pub floor: Vec<Piece>,
    pub office: OfficeLook,
    pub company: Company,
    pub credits_spent: f64,
    pub next_uid: u64,
}

impl Default for State {
    fn default() -> Self {
        let now = now_ms();
        State {
            version: 1,
            cash: 0.0,
            lifetime: 0.0,
            last_tick: now,
            started_at: now,
            by_agent: HashMap::new(),
            desk_items: BTreeMap::new(),
            desks: HashMap::new(),
            floor: Vec::new(),
            office: OfficeLook::default(),
            company: Company {
                run: Run {
                    started_at: now,
                    ..Run::default()
                },
                ..Company::default()
            },
            credits_spent: 0.0,
            next_uid: 1,
        }
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

pub struct Engine {
    pub state: State,
    /// Credits earned so far, from the usage logs.
    pub credits_total: f64,
    pub credits_since: Option<i64>,
    path: Option<PathBuf>,
    dirty: bool,
}

impl Engine {
    pub fn new(state: State, path: Option<PathBuf>) -> Engine {
        Engine {
            state,
            credits_total: 0.0,
            credits_since: None,
            path,
            dirty: false,
        }
    }

    pub fn load(path: PathBuf) -> anyhow::Result<Engine> {
        let state = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|err| anyhow::anyhow!("{} is unreadable: {err}", path.display()))?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(err) => return Err(err.into()),
        };
        Ok(Engine::new(state, Some(path)))
    }

    pub fn save(&mut self) -> anyhow::Result<()> {
        self.dirty = false;
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(&self.state)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    fn changed(&mut self) {
        self.dirty = true;
    }

    // ---------- desks ----------

    pub fn items_at(&self, desk: usize) -> Option<&BTreeMap<String, u32>> {
        self.state.desk_items.get(&desk)
    }

    pub fn count_at(&self, desk: usize, item: &str) -> u32 {
        self.items_at(desk)
            .and_then(|items| items.get(item))
            .copied()
            .unwrap_or(0)
    }

    /// Extra income at `desk` from its upgrades: 0.15 is +15%.
    pub fn bonus_at(&self, desk: usize) -> f64 {
        self.items_at(desk).map_or(0.0, |items| {
            items
                .iter()
                .filter_map(|(id, n)| Some(catalog::item_by_id(id)?.bonus * *n as f64))
                .sum()
        })
    }

    pub fn floor_bonus(&self) -> f64 {
        self.placed()
            .filter_map(|piece| catalog::item_by_id(&piece.item))
            .map(|item| item.bonus)
            .sum()
    }

    pub fn multiplier(&self) -> f64 {
        catalog::multiplier_for(self.state.company.rounds)
    }

    pub fn rate_at(&self, desk: Option<usize>) -> f64 {
        BASE_RATE
            * (1.0 + desk.map_or(0.0, |desk| self.bonus_at(desk)) + self.floor_bonus())
            * self.multiplier()
    }

    pub fn per_second(&self, agents: &[Agent]) -> f64 {
        agents
            .iter()
            .filter(|agent| agent.status == Status::Working)
            .map(|agent| self.rate_at(self.state.desks.get(&agent.pane_id).copied()))
            .sum()
    }

    /// Each agent keeps its desk; gone agents free theirs. Newcomers take the
    /// free desk with the biggest upgrade bonus, then the lowest-numbered one.
    pub fn assign_desks(&mut self, agents: &[Agent]) {
        let live: HashSet<&str> = agents.iter().map(|agent| agent.pane_id.as_str()).collect();
        let before = self.state.desks.len();
        self.state
            .desks
            .retain(|pane, _| live.contains(pane.as_str()));
        let mut changed = before != self.state.desks.len();
        let mut used: HashSet<usize> = self.state.desks.values().copied().collect();
        let mut upgraded: Vec<usize> = self
            .state
            .desk_items
            .keys()
            .copied()
            .filter(|desk| self.bonus_at(*desk) > 0.0)
            .collect();
        upgraded.sort_by(|a, b| {
            self.bonus_at(*b)
                .total_cmp(&self.bonus_at(*a))
                .then(a.cmp(b))
        });
        let mut next = 0;
        for agent in agents {
            if self.state.desks.contains_key(&agent.pane_id) {
                continue;
            }
            let desk = match upgraded.iter().find(|desk| !used.contains(desk)) {
                Some(desk) => *desk,
                None => {
                    while used.contains(&next) {
                        next += 1;
                    }
                    next
                }
            };
            used.insert(desk);
            self.state.desks.insert(agent.pane_id.clone(), desk);
            changed = true;
        }
        if changed {
            self.changed();
        }
    }

    pub fn agent_at(&self, desk: usize) -> Option<&str> {
        self.state
            .desks
            .iter()
            .find(|(_, at)| **at == desk)
            .map(|(pane, _)| pane.as_str())
    }

    // ---------- earning ----------

    fn pay(&mut self, pane: &str, seconds: f64) {
        let earned = seconds.max(0.0) * self.rate_at(self.state.desks.get(pane).copied());
        self.state.cash += earned;
        self.state.lifetime += earned;
        self.state.company.run.earned += earned;
        *self.state.by_agent.entry(pane.to_string()).or_default() += earned;
    }

    /// Pays every working agent for the time since the last tick.
    pub fn tick(&mut self, agents: &[Agent], now: i64) {
        self.assign_desks(agents);
        let seconds = (now - self.state.last_tick).max(0) as f64 / 1000.0;
        // A gap longer than a few seconds means the office was shut (or the
        // machine slept); `pay_offline` covers shut time from the journal.
        let seconds = seconds.min(5.0);
        for agent in agents
            .iter()
            .filter(|agent| agent.status == Status::Working)
        {
            self.pay(&agent.pane_id, seconds);
        }
        let live: HashSet<&str> = agents.iter().map(|agent| agent.pane_id.as_str()).collect();
        self.state
            .by_agent
            .retain(|pane, _| live.contains(pane.as_str()));
        let working = agents
            .iter()
            .filter(|agent| agent.status == Status::Working)
            .count() as u32;
        let run = &mut self.state.company.run;
        run.peak_working = run.peak_working.max(working);
        self.state.last_tick = now;
        self.changed();
    }

    /// Pays for the time the office was shut, from journal working seconds.
    /// Returns what was paid.
    pub fn pay_offline(&mut self, seconds: &HashMap<String, f64>, now: i64) -> f64 {
        let before = self.state.cash;
        for (pane, seconds) in seconds {
            self.pay(pane, *seconds);
        }
        self.state.last_tick = now;
        self.changed();
        self.state.cash - before
    }

    pub fn earned_by(&self, pane: &str) -> f64 {
        self.state.by_agent.get(pane).copied().unwrap_or(0.0)
    }

    // ---------- buying ----------

    pub fn credits(&self) -> f64 {
        (self.credits_total - self.state.credits_spent).max(0.0)
    }

    pub fn can_afford(&self, price: f64, credits: bool) -> bool {
        if credits {
            self.credits() >= price
        } else {
            self.state.cash >= price
        }
    }

    fn spend(&mut self, price: f64, credits: bool) {
        if credits {
            self.state.credits_spent += price;
        } else {
            self.state.cash -= price;
        }
    }

    pub fn fits_desk(&self, item: &Item, desk: usize) -> bool {
        self.count_at(desk, item.id) < item.max
    }

    pub fn buy_desk_item(&mut self, item: &Item, desk: usize) -> bool {
        if item.kind != Kind::Desk
            || !self.can_afford(item.price, item.credits)
            || !self.fits_desk(item, desk)
        {
            return false;
        }
        self.spend(item.price, item.credits);
        *self
            .state
            .desk_items
            .entry(desk)
            .or_default()
            .entry(item.id.to_string())
            .or_default() += 1;
        self.changed();
        true
    }

    pub fn owned(&self, item: &str) -> u32 {
        self.state
            .floor
            .iter()
            .filter(|piece| piece.item == item)
            .count() as u32
    }

    pub fn can_buy_piece(&self, item: &Item) -> bool {
        self.can_afford(item.price, item.credits) && self.owned(item.id) < item.max
    }

    pub fn buy_piece(&mut self, item: &Item, x: i32, y: i32) -> bool {
        if !matches!(item.kind, Kind::Floor | Kind::Wall) || !self.can_buy_piece(item) {
            return false;
        }
        self.spend(item.price, item.credits);
        let uid = self.state.next_uid;
        self.state.next_uid += 1;
        self.state.floor.push(Piece {
            uid,
            item: item.id.to_string(),
            x,
            y,
            placed: true,
        });
        self.changed();
        true
    }

    pub fn placed(&self) -> impl Iterator<Item = &Piece> {
        self.state.floor.iter().filter(|piece| piece.placed)
    }

    pub fn stored(&self) -> impl Iterator<Item = &Piece> {
        self.state.floor.iter().filter(|piece| !piece.placed)
    }

    pub fn move_piece(&mut self, uid: u64, x: i32, y: i32) {
        if let Some(piece) = self.state.floor.iter_mut().find(|piece| piece.uid == uid) {
            piece.x = x;
            piece.y = y;
            piece.placed = true;
            self.changed();
        }
    }

    pub fn store_piece(&mut self, uid: u64) {
        if let Some(piece) = self.state.floor.iter_mut().find(|piece| piece.uid == uid) {
            piece.placed = false;
            self.changed();
        }
    }

    // ---------- the office's looks ----------

    pub fn can_style(&self) -> bool {
        !self.level().garage
    }

    pub fn owns_style(&self, id: &str) -> bool {
        self.state.office.owned.iter().any(|owned| owned == id)
    }

    pub fn style_in_use(&self, id: &str) -> bool {
        catalog::style_by_id(id).is_some_and(|style| match style.part {
            "floor" => self.state.office.floor == style.style,
            _ => self.state.office.wall == style.style,
        })
    }

    /// Buys a style if needed, then puts it to use. False if it can't.
    pub fn use_style(&mut self, id: &str) -> bool {
        let Some(style) = catalog::style_by_id(id) else {
            return false;
        };
        if !self.can_style() {
            return false;
        }
        if !self.owns_style(id) {
            if !self.can_afford(style.price, false) {
                return false;
            }
            self.spend(style.price, false);
            self.state.office.owned.push(id.to_string());
        }
        match style.part {
            "floor" => self.state.office.floor = style.style.to_string(),
            _ => self.state.office.wall = style.style.to_string(),
        }
        self.changed();
        true
    }

    // ---------- growth ----------

    pub fn level(&self) -> &'static catalog::Level {
        &LEVELS[self.state.company.level.min(LEVELS.len() - 1)]
    }

    pub fn next_level(&self) -> Option<&'static catalog::Level> {
        LEVELS.get(self.state.company.level + 1)
    }

    pub fn next_goals(&self) -> Vec<Goal> {
        let company = &self.state.company;
        match self.next_level() {
            Some(_) => catalog::level_goals(company.level + 1, company.rounds),
            None => catalog::round_goals(company.rounds),
        }
    }

    /// How far a goal is: (have, need).
    pub fn progress(&self, goal: Goal) -> (f64, f64) {
        match goal {
            Goal::Earned(amount) => (self.state.company.run.earned, amount),
            Goal::FloorPieces(n) => (
                self.state
                    .floor
                    .iter()
                    .filter(|piece| {
                        catalog::item_by_id(&piece.item)
                            .is_some_and(|item| item.kind == Kind::Floor)
                    })
                    .count() as f64,
                n as f64,
            ),
            Goal::UpgradedDesks(n) => (
                self.state
                    .desk_items
                    .keys()
                    .filter(|desk| self.bonus_at(**desk) > 0.0)
                    .count() as f64,
                n as f64,
            ),
            Goal::WorkingAtOnce(n) => (self.state.company.run.peak_working as f64, n as f64),
        }
    }

    fn goals_met(&self) -> bool {
        self.next_goals().into_iter().all(|goal| {
            let (have, need) = self.progress(goal);
            have >= need
        })
    }

    pub fn can_move(&self) -> bool {
        self.next_level().is_some() && self.goals_met()
    }

    /// Moves to the next office. Desks, their upgrades, furniture and wall
    /// pieces come along; the floor and wall styles stay behind.
    pub fn move_up(&mut self, now: i64) -> bool {
        if !self.can_move() {
            return false;
        }
        let company = &mut self.state.company;
        company.level += 1;
        company.history.push(History {
            at: now,
            moved: Some(company.level),
            round: None,
            earned: None,
        });
        self.state.office = OfficeLook::default();
        self.changed();
        true
    }

    pub fn next_round(&self) -> Option<&'static str> {
        let rounds = self.state.company.rounds as usize;
        (self.next_level().is_none() && rounds < ROUNDS.len()).then(|| ROUNDS[rounds])
    }

    pub fn can_raise(&self) -> bool {
        self.next_round().is_some() && self.goals_met()
    }

    /// Raises the next round: cash, upgrades, furniture and the office go,
    /// spent credits come back, and income rises for good.
    pub fn raise(&mut self, now: i64) -> bool {
        if !self.can_raise() {
            return false;
        }
        let state = &mut self.state;
        let company = &mut state.company;
        company.rounds += 1;
        company.level = 0;
        company.history.push(History {
            at: now,
            moved: None,
            round: Some(company.rounds),
            earned: Some(company.run.earned),
        });
        company.run = Run {
            started_at: now,
            ..Run::default()
        };
        state.cash = 0.0;
        state.desk_items.clear();
        state.floor.clear();
        state.office = OfficeLook::default();
        state.credits_spent = 0.0;
        self.changed();
        true
    }

    pub fn raised_at(&self, round: u32) -> Option<i64> {
        self.state
            .company
            .history
            .iter()
            .find(|entry| entry.round == Some(round))
            .map(|entry| entry.at)
    }

    /// Any move or raise possible right now?
    pub fn growth_ready(&self) -> bool {
        self.can_move() || self.can_raise()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::office::catalog::{DESK_ITEMS, FLOOR_ITEMS};

    fn agent(pane: &str, status: Status) -> Agent {
        Agent {
            pane_id: pane.into(),
            name: pane.into(),
            kind: "claude".into(),
            status,
        }
    }

    fn item(id: &str) -> &'static Item {
        DESK_ITEMS
            .iter()
            .chain(FLOOR_ITEMS)
            .find(|item| item.id == id)
            .unwrap()
    }

    #[test]
    fn working_agents_earn_a_cent_a_second() {
        let mut engine = Engine::new(State::default(), None);
        let start = engine.state.last_tick;
        let agents = [agent("p1", Status::Working), agent("p2", Status::Idle)];
        engine.tick(&agents, start + 1000);
        engine.tick(&agents, start + 2000);
        assert!((engine.state.cash - 0.02).abs() < 1e-9);
        assert!((engine.earned_by("p1") - 0.02).abs() < 1e-9);
        assert_eq!(engine.earned_by("p2"), 0.0);
        assert_eq!(engine.state.company.run.peak_working, 1);
    }

    #[test]
    fn upgrades_raise_their_desk_and_newcomers_take_the_best_desk() {
        let mut engine = Engine::new(State::default(), None);
        engine.state.cash = 200.0;
        assert!(engine.buy_desk_item(item("chair"), 4));
        assert!(engine.buy_desk_item(item("monitor"), 4));
        assert!(engine.buy_desk_item(item("monitor"), 4));
        assert!(
            !engine.buy_desk_item(item("monitor"), 4),
            "two monitors at most"
        );
        assert!((engine.state.cash - 75.0).abs() < 1e-9);
        engine.assign_desks(&[agent("p1", Status::Working)]);
        assert_eq!(engine.state.desks["p1"], 4);
        assert!((engine.rate_at(Some(4)) - 0.0125).abs() < 1e-9);
        engine.assign_desks(&[agent("p1", Status::Working), agent("p2", Status::Idle)]);
        assert_eq!(engine.state.desks["p2"], 0);
    }

    #[test]
    fn coffee_raises_every_desk() {
        let mut engine = Engine::new(State::default(), None);
        engine.state.cash = 80.0;
        assert!(engine.buy_piece(item("coffee"), 80, 20));
        assert!((engine.rate_at(None) - 0.0105).abs() < 1e-9);
        let uid = engine.state.floor[0].uid;
        engine.store_piece(uid);
        assert_eq!(engine.rate_at(None), BASE_RATE);
    }

    #[test]
    fn moving_needs_the_goals_and_raising_starts_over() {
        let mut engine = Engine::new(State::default(), None);
        assert!(!engine.can_move());
        engine.state.company.run.earned = 150.0;
        for x in 0..3 {
            engine.state.floor.push(Piece {
                uid: x,
                item: "bigplant".into(),
                x: 0,
                y: 0,
                placed: true,
            });
        }
        assert!(engine.move_up(1));
        assert_eq!(engine.level().name, "Loft");
        engine.state.company.level = 3;
        assert_eq!(engine.next_round(), Some("Seed"));
        engine.state.company.run.earned = 3000.0;
        engine.state.cash = 99.0;
        engine.state.credits_spent = 10.0;
        assert!(engine.raise(2));
        assert_eq!(engine.state.company.level, 0);
        assert_eq!(engine.state.cash, 0.0);
        assert_eq!(engine.state.credits_spent, 0.0);
        assert!(engine.state.floor.is_empty());
        assert_eq!(engine.multiplier(), 1.5);
        assert_eq!(engine.raised_at(1), Some(2));
        assert_eq!(engine.next_goals(), catalog::level_goals(1, 1));
    }

    #[test]
    fn styles_cost_once_and_not_in_the_garage() {
        let mut engine = Engine::new(State::default(), None);
        engine.state.cash = 50.0;
        assert!(!engine.use_style("floor-tiles"));
        engine.state.company.level = 1;
        assert!(engine.use_style("floor-tiles"));
        assert!(engine.use_style("floor-wood"));
        assert!(engine.use_style("floor-tiles"));
        assert_eq!(engine.state.cash, 25.0);
        assert!(engine.style_in_use("floor-tiles"));
    }
}
