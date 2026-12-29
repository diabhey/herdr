//! The books: what the sessions spent, added up by day, floor, project,
//! session and model. Dollars are usage at the price list in force; tokens a
//! price doesn't cover are counted beside them and never as zero dollars.

use super::income::Income;
use crate::accounts::Signins;
use crate::building::Building;
use crate::sessions::spend::{Account, Prices, rate_model};
use crate::sessions::team::short_model;
use crate::sessions::{self, local_day};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Days on the chart.
pub const CHART_DAYS: usize = 30;
/// Days the office's own small chart shows.
pub const STRIP_DAYS: usize = 14;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Period {
    Today,
    #[default]
    Week,
    Month,
}

impl Period {
    pub const ALL: [Period; 3] = [Period::Today, Period::Week, Period::Month];

    pub fn days(self) -> usize {
        match self {
            Period::Today => 1,
            Period::Week => 7,
            Period::Month => 30,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Period::Today => "today",
            Period::Week => "7 days",
            Period::Month => "30 days",
        }
    }

    pub fn next(self) -> Period {
        match self {
            Period::Today => Period::Week,
            Period::Week => Period::Month,
            Period::Month => Period::Today,
        }
    }
}

/// A session's account and the floor with its subscription.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub account: Account,
    pub floor: usize,
}

/// Put every account on its floor. Done once when the accounts, the building
/// or a sign-in change, since finding a floor asks the file system.
pub fn place(accounts: Vec<Account>, building: &Building, signins: &Signins) -> Vec<Placed> {
    accounts
        .into_iter()
        .map(|account| Placed {
            floor: building.floor_of_transcript(
                // `claude work`: the harness, then its folder's name.
                account
                    .meta
                    .harness
                    .split(' ')
                    .next()
                    .and_then(sessions::Provider::from_agent),
                &account.path,
                account.meta.cwd.as_deref(),
                account.meta.last,
                signins,
            ),
            account,
        })
        .collect()
}

/// The local days up to today: `names[0]` is today, `names[1]` yesterday.
pub struct Calendar {
    pub names: Vec<String>,
    index: HashMap<String, usize>,
}

impl Calendar {
    pub fn new(now: i64, span: usize) -> Calendar {
        let (_, midnight) = local_day(now);
        // Noon of each day, so a clock change doesn't skip or repeat one.
        let names: Vec<String> = (0..span as i64)
            .map(|ago| local_day(midnight - ago * 86_400 + 43_200).0)
            .collect();
        let index = names
            .iter()
            .enumerate()
            .map(|(ago, name)| (name.clone(), ago))
            .collect();
        Calendar { names, index }
    }

    /// How many days ago a day was, when it is within the span.
    pub fn ago(&self, day: &str) -> Option<usize> {
        self.index.get(day).copied()
    }
}

/// One bar: a floor, a project, a session or a model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub name: String,
    /// Said beside the name: a session's harness and project.
    pub detail: String,
    pub cost: f64,
    pub tokens: u64,
    /// Tokens no price covers. They are in `tokens` and not in `cost`.
    pub unpriced: u64,
    /// The floor it is on, for its colour. None when it spans floors.
    pub floor: Option<usize>,
}

impl Line {
    fn add(&mut self, cost: Option<f64>, tokens: u64) {
        self.tokens += tokens;
        match cost {
            Some(cost) => self.cost += cost,
            None => self.unpriced += tokens,
        }
    }
}

/// One day on the chart.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Day {
    /// `YYYY-MM-DD`.
    pub day: String,
    /// Dollars per floor, ground floor first.
    pub floors: Vec<f64>,
}

impl Day {
    pub fn total(&self) -> f64 {
        self.floors.iter().sum()
    }
}

pub struct Query<'a> {
    pub building: &'a Building,
    pub prices: &'a Prices,
    pub income: &'a Income,
    /// One floor, or the whole building.
    pub scope: Option<usize>,
    pub period: Period,
    /// Sessions whose harness records no usage: floor and last write.
    pub unread: &'a [(usize, i64)],
    pub now: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub period: Period,
    pub scope: Option<usize>,
    /// The last `CHART_DAYS` days in scope, oldest first, today last.
    pub days: Vec<Day>,
    pub today: f64,
    pub week: f64,
    pub month: f64,
    /// The period in scope, and the one of the same length before it.
    pub total: Line,
    pub before: f64,
    /// Every floor over the period, whatever the scope: the building at a glance.
    pub floors: Vec<Line>,
    pub projects: Vec<Line>,
    pub sessions: Vec<Line>,
    pub models: Vec<Line>,
    /// Models without a price and their tokens in the period, most first.
    pub unpriced: Vec<(String, u64)>,
    pub budget_30d: Option<f64>,
    pub price_reminder: Option<String>,
    /// Sessions in the period whose spend can't be read at all.
    pub unread: usize,
    pub unpriced_searches: u64,
    /// Money made in the period. None: nothing is recorded.
    pub made: Option<f64>,
    pub made_trouble: Option<String>,
    /// What the plans in scope cost a month, when the building file says.
    pub plans: Option<f64>,
}

/// A project's name on its floor: the path under the floor's folder, or the
/// whole path with the home folder shortened.
fn project_name(building: &Building, floor: usize, project: &str) -> String {
    let path = Path::new(project);
    let under = building.floors.get(floor).and_then(|floor| {
        floor
            .roots
            .iter()
            .filter_map(|root| path.strip_prefix(root).ok())
            .find(|rest| !rest.as_os_str().is_empty())
    });
    match under {
        Some(rest) => rest.to_string_lossy().into_owned(),
        None => sessions::tilde(project),
    }
}

/// `opus`, `fable fast`, `gpt-6.2-sol long prompts`.
fn rate_name(rate: &str) -> String {
    let (model, fast, long) = rate_model(rate);
    let mut name = match model.strip_prefix("claude-") {
        // `opus 5.5`, not `opus`: two generations are priced apart.
        Some(rest) => match rest.split_once('-') {
            Some((family, version)) => format!("{family} {}", version.replace('-', ".")),
            None => short_model(&model),
        },
        None => model,
    };
    if fast {
        name.push_str(" fast");
    }
    if long {
        name.push_str(" long prompts");
    }
    name
}

fn sorted(lines: impl IntoIterator<Item = Line>) -> Vec<Line> {
    let mut lines: Vec<Line> = lines
        .into_iter()
        .filter(|line| line.tokens > 0 || line.cost > 0.0)
        .collect();
    lines.sort_by(|a, b| {
        b.cost
            .total_cmp(&a.cost)
            .then(b.unpriced.cmp(&a.unpriced))
            .then(a.name.cmp(&b.name))
    });
    lines
}

pub fn report(placed: &[Placed], query: &Query) -> Report {
    let building = query.building;
    let floors = building.floors.len();
    let span = query.period.days();
    let calendar = Calendar::new(query.now, (span * 2).max(CHART_DAYS));
    let in_scope = |floor: usize| query.scope.is_none_or(|scope| scope == floor);
    let mut report = Report {
        period: query.period,
        budget_30d: building.budget_30d,
        price_reminder: crate::sessions::spend::price_reminder(query.now),
        scope: query.scope,
        days: (0..CHART_DAYS)
            .rev()
            .map(|ago| Day {
                day: calendar.names[ago].clone(),
                floors: vec![0.0; floors],
            })
            .collect(),
        floors: building
            .floors
            .iter()
            .enumerate()
            .map(|(index, floor)| Line {
                name: format!("{} {}", Building::level(index), floor.name),
                floor: Some(index),
                ..Line::default()
            })
            .collect(),
        ..Report::default()
    };
    let mut projects: HashMap<(usize, String), Line> = HashMap::new();
    let mut models: HashMap<String, Line> = HashMap::new();
    let mut unpriced: HashMap<String, u64> = HashMap::new();
    let mut session_lines = Vec::new();
    for Placed { account, floor } in placed {
        let floor = (*floor).min(floors.saturating_sub(1));
        let mut session = Line {
            floor: Some(floor),
            ..Line::default()
        };
        for (day, rates) in &account.days {
            let Some(ago) = calendar.ago(day) else {
                continue;
            };
            for (rate, tokens) in rates {
                let cost = query.prices.cost(rate, tokens);
                let count = tokens.total();
                if ago < span
                    && let Some(line) = report.floors.get_mut(floor)
                {
                    line.add(cost, count);
                }
                if !in_scope(floor) {
                    continue;
                }
                let dollars = cost.unwrap_or(0.0);
                if ago < CHART_DAYS {
                    report.days[CHART_DAYS - 1 - ago].floors[floor] += dollars;
                    report.month += dollars;
                }
                if ago < 7 {
                    report.week += dollars;
                }
                if ago == 0 {
                    report.today += dollars;
                }
                if (span..span * 2).contains(&ago) {
                    report.before += dollars;
                }
                if ago >= span {
                    continue;
                }
                if query.prices.missing_search_fee(rate, tokens) {
                    report.unpriced_searches += tokens.searches;
                }
                report.total.add(cost, count);
                session.add(cost, count);
                let project = account
                    .meta
                    .project
                    .clone()
                    .or_else(|| account.meta.cwd.clone())
                    .unwrap_or_default();
                projects
                    .entry((floor, project))
                    .or_insert_with(|| Line {
                        floor: Some(floor),
                        ..Line::default()
                    })
                    .add(cost, count);
                models.entry(rate.clone()).or_default().add(cost, count);
                if cost.is_none() {
                    *unpriced.entry(rate.clone()).or_default() += count;
                }
            }
        }
        if session.tokens > 0 {
            let folder = account
                .meta
                .project
                .as_deref()
                .or(account.meta.cwd.as_deref())
                .and_then(|path| Path::new(path).file_name())
                .map(|name| name.to_string_lossy().into_owned());
            session.name = account
                .meta
                .title
                .as_deref()
                .map(|title| sessions::first_line(title, 80))
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| {
                    account
                        .path
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().chars().take(8).collect())
                        .unwrap_or_default()
                });
            session.detail = [Some(account.meta.harness.clone()), folder]
                .into_iter()
                .flatten()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            session_lines.push(session);
        }
    }
    report.projects = sorted(projects.into_iter().map(|((floor, project), mut line)| {
        line.name = if project.is_empty() {
            "no folder recorded".into()
        } else {
            project_name(building, floor, &project)
        };
        line
    }));
    report.models = sorted(models.into_iter().map(|(rate, mut line)| {
        line.name = rate_name(&rate);
        line
    }));
    report.sessions = sorted(session_lines);
    let mut unpriced: Vec<(String, u64)> = unpriced.into_iter().collect();
    unpriced.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    report.unpriced = unpriced;

    let (_, midnight) = local_day(query.now);
    let period_start = midnight - (span as i64 - 1) * 86_400;
    report.unread = query
        .unread
        .iter()
        .filter(|(floor, modified)| in_scope(*floor) && *modified >= period_start)
        .count();
    let floor_id = query
        .scope
        .and_then(|scope| building.floors.get(scope))
        .map(|floor| floor.id.as_str());
    let since = &calendar.names[span - 1];
    // A scope that isn't a floor of this building has no income of its own.
    report.made = match (query.scope, floor_id) {
        (Some(_), None) => None,
        _ => query.income.made(floor_id, since),
    };
    report.made_trouble.clone_from(&query.income.trouble);
    let plans: Vec<f64> = match query.scope {
        Some(scope) => building.harnesses_on(scope),
        None => building.harnesses.iter().collect(),
    }
    .into_iter()
    .filter_map(|harness| harness.monthly)
    .collect();
    report.plans = (!plans.is_empty()).then(|| plans.iter().sum());
    report
}

/// What the office shows of the books without opening the board room.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub month: f64,
    pub today: f64,
    pub week: f64,
    /// Today's spend per floor, ground floor first.
    pub floors: Vec<f64>,
    /// The last `STRIP_DAYS` days, oldest first, today last.
    pub days: Vec<f64>,
    /// Each session's spend today and over the days kept, by transcript.
    pub sessions: HashMap<PathBuf, (f64, f64)>,
    /// Some tokens today have no price.
    pub unpriced: bool,
}

pub fn summary(placed: &[Placed], building: &Building, prices: &Prices, now: i64) -> Summary {
    let calendar = Calendar::new(now, CHART_DAYS);
    let floors = building.floors.len();
    let mut summary = Summary {
        floors: vec![0.0; floors],
        days: vec![0.0; STRIP_DAYS],
        ..Summary::default()
    };
    for Placed { account, floor } in placed {
        let (mut today, mut kept) = (0.0, 0.0);
        for (day, rates) in &account.days {
            let ago = calendar.ago(day);
            for (rate, tokens) in rates {
                let cost = prices.cost(rate, tokens);
                let dollars = cost.unwrap_or(0.0);
                kept += dollars;
                let Some(ago) = ago else {
                    continue;
                };
                summary.month += dollars;
                if ago < STRIP_DAYS {
                    summary.days[STRIP_DAYS - 1 - ago] += dollars;
                }
                if ago < 7 {
                    summary.week += dollars;
                }
                if ago == 0 {
                    today += dollars;
                    summary.unpriced |= (cost.is_none() && tokens.total() > 0)
                        || prices.missing_search_fee(rate, tokens);
                }
            }
        }
        summary.today += today;
        if let Some(total) = summary.floors.get_mut(*floor) {
            *total += today;
        }
        summary.sessions.insert(account.path.clone(), (today, kept));
    }
    summary
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::building::parse;
    use crate::sessions::parse_rfc3339;
    use crate::sessions::spend::{Meta, Tokens};

    pub const BUILDING: &str = r#"
name = "HQ"
[[floors]]
id = "personal"
name = "Personal"
roots = ["/w/code"]
harnesses = ["claude"]
[[floors]]
id = "work"
name = "Work"
roots = ["/w/work"]
harnesses = ["claude-work"]
[[harnesses]]
id = "claude"
monthly = 200
[[harnesses]]
id = "claude-work"
kind = "claude"
monthly = 100
"#;

    pub fn now() -> i64 {
        parse_rfc3339("2026-12-11T12:00:00Z").expect("time")
    }

    /// An account that spent `output` tokens of a model on each of some days.
    pub fn account(name: &str, cwd: &str, days: &[(i64, &str, u64)]) -> Account {
        let mut account = Account {
            path: PathBuf::from(format!("/t/{name}.jsonl")),
            meta: Meta {
                cwd: Some(cwd.into()),
                project: Some(cwd.into()),
                harness: "claude".into(),
                title: Some(format!("{name} task")),
                last: now(),
            },
            days: Default::default(),
        };
        for (ago, rate, output) in days {
            let day = local_day(now() - ago * 86_400).0;
            account
                .days
                .entry(day)
                .or_default()
                .entry((*rate).to_owned())
                .or_default()
                .add(&Tokens {
                    output: *output,
                    ..Tokens::default()
                });
        }
        account
    }

    pub fn placed(building: &Building) -> Vec<Placed> {
        place(
            vec![
                // $20 today and $40 three days ago, on the Personal floor.
                account(
                    "herdr",
                    "/w/code/herdr",
                    &[
                        (0, "claude-opus-5-5", 1_000_000),
                        (3, "claude-fable-5-2", 1_000_000),
                    ],
                ),
                // $10 today, $5 ten days ago and an unpriced model, on Work.
                account(
                    "shop",
                    "/w/work/shop",
                    &[
                        (0, "claude-sonnet-5-5", 1_000_000),
                        (10, "claude-haiku-5-5", 10_000_000),
                        (1, "gpt-9-nova", 700_000),
                    ],
                ),
                // $20 two days ago, in another Work project.
                account("api", "/w/work/api", &[(2, "claude-opus-5-5", 1_000_000)]),
            ],
            building,
            &Signins::default(),
        )
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn the_building_adds_up_by_floor_project_session_and_model() {
        let building = parse(BUILDING, Path::new("/w")).expect("parses");
        let placed = placed(&building);
        let income = Income::default();
        let prices = Prices::default();
        let unread = [(1, now()), (1, now() - 20 * 86_400), (0, now())];
        let query = |scope, period| Query {
            building: &building,
            prices: &prices,
            income: &income,
            scope,
            period,
            unread: &unread,
            now: now(),
        };
        let week = report(&placed, &query(None, Period::Week));
        assert!(close(week.today, 30.0), "{}", week.today);
        assert!(close(week.week, 90.0), "{}", week.week);
        assert!(close(week.month, 95.0), "{}", week.month);
        assert!(close(week.total.cost, 90.0));
        // The seven days before these seven held the $5 of ten days ago.
        assert!(close(week.before, 5.0), "{}", week.before);
        let names = |lines: &[Line]| -> Vec<(String, f64)> {
            lines
                .iter()
                .map(|line| (line.name.clone(), line.cost))
                .collect()
        };
        assert_eq!(
            names(&week.floors),
            [("G Personal".to_owned(), 60.0), ("1 Work".to_owned(), 30.0)]
        );
        assert_eq!(
            names(&week.projects),
            [
                ("herdr".to_owned(), 60.0),
                ("api".to_owned(), 20.0),
                ("shop".to_owned(), 10.0)
            ]
        );
        assert_eq!(week.sessions[0].name, "herdr task");
        assert_eq!(week.sessions[0].detail, "claude · herdr");
        assert_eq!(
            names(&week.models),
            [
                // Equal spend: by name.
                ("fable 5.2".to_owned(), 40.0),
                ("opus 5.5".to_owned(), 40.0),
                ("sonnet 5.5".to_owned(), 10.0),
                ("gpt-9-nova".to_owned(), 0.0),
            ]
        );
        // Tokens without a price are said, with their model, and never as $0 spent.
        assert_eq!(week.unpriced, [("gpt-9-nova".to_owned(), 700_000)]);
        assert_eq!(week.total.unpriced, 700_000);
        // Two Cursor sessions wrote within the week; the third is older.
        assert_eq!(week.unread, 2);
        assert_eq!(week.plans, Some(300.0));
        // Nothing recorded is not the same as nothing made.
        assert_eq!(week.made, None);
        // The chart ends today, and each day is split by floor.
        assert_eq!(week.days.len(), CHART_DAYS);
        assert_eq!(week.days[CHART_DAYS - 1].floors, [20.0, 10.0]);
        assert_eq!(week.days[CHART_DAYS - 4].floors, [40.0, 0.0]);
        assert!(close(week.days[CHART_DAYS - 11].total(), 5.0));

        // One floor: its own days, projects and plans; every floor still listed.
        let work = report(&placed, &query(Some(1), Period::Month));
        assert!(close(work.total.cost, 35.0), "{}", work.total.cost);
        assert!(close(work.today, 10.0));
        assert_eq!(work.days[CHART_DAYS - 1].floors, [0.0, 10.0]);
        assert_eq!(work.projects.len(), 2);
        assert_eq!(work.floors.len(), 2);
        assert!(close(work.floors[0].cost, 60.0));
        assert_eq!(work.plans, Some(100.0));
        assert_eq!(work.unread, 2);

        let today = report(&placed, &query(None, Period::Today));
        assert!(close(today.total.cost, 30.0));
        assert_eq!(today.unpriced, []);
        assert_eq!(today.unread, 2);
    }

    #[test]
    fn money_made_is_counted_for_the_period_and_the_floor() {
        let building = parse(BUILDING, Path::new("/w")).expect("parses");
        let day = |ago: i64| local_day(now() - ago * 86_400).0;
        let income = Income {
            entries: vec![
                super::super::income::Entry {
                    day: day(2),
                    amount: 900.0,
                    floor: Some("work".into()),
                    note: String::new(),
                },
                super::super::income::Entry {
                    day: day(20),
                    amount: 100.0,
                    floor: None,
                    note: String::new(),
                },
            ],
            trouble: None,
        };
        let prices = Prices::default();
        let made = |scope, period| {
            report(
                &[],
                &Query {
                    building: &building,
                    prices: &prices,
                    income: &income,
                    scope,
                    period,
                    unread: &[],
                    now: now(),
                },
            )
            .made
        };
        assert_eq!(made(None, Period::Week), Some(900.0));
        assert_eq!(made(None, Period::Month), Some(1000.0));
        assert_eq!(made(Some(1), Period::Month), Some(900.0));
        assert_eq!(made(Some(0), Period::Month), Some(0.0));
        assert_eq!(made(None, Period::Today), Some(0.0));
    }

    #[test]
    fn the_office_gets_today_by_floor_and_each_sessions_spend() {
        let building = parse(BUILDING, Path::new("/w")).expect("parses");
        let placed = placed(&building);
        let summary = summary(&placed, &building, &Prices::default(), now());
        assert!(close(summary.today, 30.0));
        assert!(close(summary.week, 90.0));
        assert_eq!(summary.floors, [20.0, 10.0]);
        assert_eq!(summary.days.len(), STRIP_DAYS);
        assert!(close(summary.days[STRIP_DAYS - 1], 30.0));
        assert!(close(summary.days[STRIP_DAYS - 4], 40.0));
        assert_eq!(
            summary.sessions.get(Path::new("/t/herdr.jsonl")),
            Some(&(20.0, 60.0))
        );
        assert_eq!(
            summary.sessions.get(Path::new("/t/shop.jsonl")),
            Some(&(10.0, 15.0))
        );
        assert!(!summary.unpriced);
    }

    #[test]
    fn rates_and_projects_get_plain_names() {
        assert_eq!(rate_name("claude-opus-5-5"), "opus 5.5");
        assert_eq!(rate_name("claude-fable-5-2+fast"), "fable 5.2 fast");
        assert_eq!(rate_name("claude-haiku-5-5+long"), "haiku 5.5 long prompts");
        assert_eq!(rate_name("gpt-6.2-sol"), "gpt-6.2-sol");
        let building = parse(BUILDING, Path::new("/w")).expect("parses");
        assert_eq!(
            project_name(&building, 0, "/w/code/acme/herdr"),
            "acme/herdr"
        );
        assert_eq!(project_name(&building, 0, "/elsewhere/x"), "/elsewhere/x");
    }
}
