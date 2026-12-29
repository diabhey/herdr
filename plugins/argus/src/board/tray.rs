//! The tray: what is waiting on you, one card at a time, with the facts to
//! decide on and a button for each thing you can do about it.
//!
//! Nothing here decides anything. Every button runs one fixed command: press
//! a key in a session's terminal, answer the server-room door, start a
//! message, or go to the terminal. `tray_view.rs` draws the card.

use super::host::{self, AgentTarget};
use super::model::Status;
use super::{Answer, Board, Lane, MACHINE, Outcome, Pending, Selected, Talk};
use crate::gate::Standing;
use ratatui::layout::Rect;
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// How many lines off the bottom of a session's screen make its question.
pub const QUESTION_LINES: usize = 16;
/// A button stays pressed this long while the session's screen catches up.
const SENT_SECONDS: i64 = 4;
/// After the card's buttons change, a click on one waits this long to count.
/// The second click of a double click, or one already on its way, would
/// otherwise land on a button that was not there when the hand moved.
const SETTLE: Duration = Duration::from_millis(600);

/// What a card asks of you.
#[derive(Clone, Debug, PartialEq)]
pub enum Ask {
    /// A session at the server-room door, with the command it wants to run.
    Door {
        socket: String,
        pane: String,
        command: String,
        folder: String,
    },
    /// A question with choices on the session's screen.
    Choice,
    /// A turn that ended: what the session said last.
    Report(Vec<String>),
}

/// One thing waiting on you.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// Names this ask and no later one from the same session, so putting one
    /// off does not hide the next.
    pub key: String,
    /// The session it is about. None for a knock from a pane that isn't one.
    pub lane: Option<String>,
    /// Its pane, to press keys in or go to.
    pub target: Option<AgentTarget>,
    /// Whether keys and text can be sent from here: not to a session in a
    /// saved machine's own herdr.
    pub local: bool,
    /// The terminal it is in, when that is not in herdr: nothing here can
    /// read its screen or go to it.
    pub outside: Option<String>,
    pub name: String,
    /// The harness, then the floor or the machine.
    pub place: String,
    /// Seconds it has waited.
    pub waited: i64,
    pub ask: Ask,
}

/// One numbered answer a session's screen offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// The key that picks it.
    pub key: String,
    pub label: String,
    /// What the screen says under the label.
    pub more: String,
}

/// What a button on the card does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// Open the card, or close it.
    Toggle,
    Close,
    /// Put this one off until it asks again.
    Later,
    Next,
    /// Pick a numbered answer.
    Pick(Choice),
    /// Send other keys to the question.
    Keys,
    LetIn,
    Refuse,
    Reply,
    Open,
}

#[derive(Debug)]
pub struct Tray {
    pub(super) open: bool,
    /// The item on the card, by key.
    pub(super) showing: Option<String>,
    /// Put off: not shown again unless you open the tray yourself.
    later: HashSet<String>,
    /// Everything that has been on the card once, so only a new ask opens it.
    known: HashSet<String>,
    /// Whose screen was read last and what it showed.
    question: Option<(String, Vec<String>)>,
    /// The answer just sent: the item, what the button said, and when.
    sent: Option<(String, String, i64)>,
    pub(super) items: Vec<Item>,
    /// Where the card was drawn, so a click on it is not a click on the
    /// building behind it.
    pub(super) rect: Option<Rect>,
    /// You have used the card since it opened. Until then it keeps to
    /// whoever has waited longest, as more of them turn up.
    touched: bool,
    /// When the card last put other buttons under the pointer.
    changed: Option<Instant>,
    /// How long its buttons take to settle after that.
    pub(super) settle: Duration,
}

impl Default for Tray {
    fn default() -> Self {
        Self {
            open: false,
            showing: None,
            later: HashSet::new(),
            known: HashSet::new(),
            question: None,
            sent: None,
            items: Vec::new(),
            rect: None,
            touched: false,
            changed: None,
            // Tests click the moment a card is drawn.
            settle: if cfg!(test) { Duration::ZERO } else { SETTLE },
        }
    }
}

impl Tray {
    /// What the card can show: everything waiting that was not put off.
    pub(super) fn visible(&self) -> Vec<&Item> {
        self.items
            .iter()
            .filter(|item| !self.later.contains(&item.key))
            .collect()
    }

    pub(super) fn shown(&self) -> Option<&Item> {
        let key = self.showing.as_ref()?;
        self.items.iter().find(|item| &item.key == key)
    }

    /// The card's place in the queue and the queue's length.
    pub(super) fn position(&self) -> (usize, usize) {
        let visible = self.visible();
        let at = visible
            .iter()
            .position(|item| Some(&item.key) == self.showing.as_ref())
            .unwrap_or(0);
        (at + 1, visible.len())
    }

    /// The screen of the item on the card, once it has been read.
    pub(super) fn question(&self) -> Option<&[String]> {
        let (key, lines) = self.question.as_ref()?;
        (Some(key) == self.showing.as_ref()).then_some(lines.as_slice())
    }

    /// What was just sent to the item on the card.
    pub(super) fn sent(&self) -> Option<&str> {
        let (key, label, _) = self.sent.as_ref()?;
        (Some(key) == self.showing.as_ref()).then_some(label.as_str())
    }

    /// Take in what is waiting now. A new ask opens the card on itself; one
    /// that was answered gives the card to the next.
    fn sync(&mut self, items: Vec<Item>, now: i64) {
        let before = self.open.then(|| self.showing.clone()).flatten();
        self.items = items;
        let here: HashSet<&str> = self.items.iter().map(|item| item.key.as_str()).collect();
        self.later.retain(|key| here.contains(key.as_str()));
        self.known.retain(|key| here.contains(key.as_str()));
        let fresh = self
            .items
            .iter()
            .find(|item| !self.known.contains(&item.key))
            .map(|item| item.key.clone());
        self.known
            .extend(self.items.iter().map(|item| item.key.clone()));
        if let Some(fresh) = fresh {
            if !self.open {
                self.open = true;
                self.touched = false;
                self.showing = Some(fresh);
            }
            // A card nobody has used yet shows the most urgent thing there
            // is. Sessions turn up over a few seconds when the office opens.
            if !self.touched {
                self.showing = self.visible().first().map(|item| item.key.clone());
            }
        }
        let visible: Vec<String> = self.visible().iter().map(|item| item.key.clone()).collect();
        if !self
            .showing
            .as_ref()
            .is_some_and(|key| visible.contains(key))
        {
            self.showing = visible.first().cloned();
        }
        if self.showing.is_none() {
            self.open = false;
        }
        if self.open && self.showing != before {
            self.changed = Some(Instant::now());
        }
        if self
            .sent
            .as_ref()
            .is_some_and(|(key, _, at)| !here.contains(key.as_str()) || now - at >= SENT_SECONDS)
        {
            self.sent = None;
        }
        if self
            .question
            .as_ref()
            .is_some_and(|(key, _)| !here.contains(key.as_str()))
        {
            self.question = None;
        }
    }
}

/// The most lines a screen may show under its menu: a hint or two, or the
/// line you type on. More than that and the numbered lines are something
/// said earlier, with work under them.
const UNDER_MENU: usize = 3;

/// A line of a screen that offers a numbered answer: whether it is the one
/// the cursor is on, its number, and its words.
///
/// Only the two cursors the harnesses draw on a menu count. A `>` quotes
/// and a `●` starts a reply, and either can stand before a numbered list
/// that is no menu.
fn numbered(line: &str) -> Option<(bool, u32, &str)> {
    let trimmed = line.trim_start();
    let unmarked = trimmed.trim_start_matches(['❯', '›']);
    let marked = unmarked.len() != trimmed.len();
    let rest = unmarked.trim_start();
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 2 {
        return None;
    }
    let number = rest[..digits].parse().ok()?;
    let label = rest[digits..].strip_prefix(['.', ')'])?;
    let label = label.strip_prefix(' ')?.trim();
    (!label.is_empty()).then_some((marked, number, label))
}

/// Split what a screen shows into the question and its numbered answers.
///
/// The answers are the last lines numbered from 1, with the cursor on one
/// of them and next to nothing under them. Anything else is not read as a
/// menu, even when a menu stands further up: a numbered run is as likely a
/// plan the session wrote, and a button must never press a key on a guess.
pub fn read(lines: &[String]) -> (Vec<String>, Vec<Choice>) {
    let none = || (lines.to_vec(), Vec::new());
    let Some(start) = lines
        .iter()
        .rposition(|line| matches!(numbered(line), Some((_, 1, _))))
    else {
        return none();
    };
    let mut choices: Vec<Choice> = Vec::new();
    let mut marked = false;
    let mut end = start;
    // Lines between two answers belong to the first of them.
    let mut loose: Vec<&str> = Vec::new();
    // How many lines each answer but the last has under it.
    let mut under: Vec<usize> = Vec::new();
    for (index, line) in lines.iter().enumerate().skip(start) {
        match numbered(line) {
            Some((mark, number, label)) if number as usize == choices.len() + 1 => {
                if let Some(last) = choices.last_mut() {
                    last.more = loose.join(" ");
                    under.push(loose.len());
                }
                loose.clear();
                marked |= mark;
                choices.push(Choice {
                    key: number.to_string(),
                    label: label.to_owned(),
                    more: String::new(),
                });
                end = index;
            }
            Some(_) => break,
            None => loose.push(line.trim()),
        }
    }
    // After the last answer come the screen's own hints. When every other
    // answer has the same few lines under it, the last has too.
    if let Some(&each) = under.first()
        && each > 0
        && under.iter().all(|lines| *lines == each)
        && loose.len() >= each
        && let Some(last) = choices.last_mut()
    {
        last.more = loose[..each].join(" ");
        end += each;
    }
    let below = lines.len() - end - 1;
    if !marked || choices.len() < 2 || choices.len() > 9 || below > UNDER_MENU {
        return none();
    }
    let question = lines[..start]
        .iter()
        .chain(&lines[end + 1..])
        .cloned()
        .collect();
    (question, choices)
}

/// The question a screen is showing, without the work above it.
///
/// A harness draws a frame or a rule over its question, and sometimes more
/// rules inside it. The cut is under the lowest rule that still leaves the
/// whole menu in view. A screen without a menu is cut under the lowest rule
/// with something to read below it, and one without rules keeps its last
/// lines.
pub fn block(screen: &str, most: usize) -> Vec<String> {
    let lines: Vec<&str> = screen.lines().collect();
    // A rule is a line of nothing but frame, most of it drawn across. A
    // blank line inside a frame has its sides and is no rule.
    let rule = |line: &&str| {
        line.chars().all(host::frame)
            && line
                .chars()
                .filter(|c| matches!(c, '─' | '━' | '═'))
                .count()
                >= 8
    };
    let under = |index: usize| host::question_lines(&lines[index + 1..].join("\n"), most);
    let rules: Vec<usize> = (0..lines.len())
        .filter(|index| rule(&lines[*index]))
        .collect();
    let whole = host::question_lines(screen, most);
    let menu = rules
        .iter()
        .rev()
        .map(|index| under(*index))
        .find(|block| !read(block).1.is_empty());
    if let Some(block) = menu {
        return block;
    }
    if !read(&whole).1.is_empty() {
        return whole;
    }
    rules
        .iter()
        .rev()
        .map(|index| under(*index))
        .find(|block| block.len() >= 2)
        .unwrap_or(whole)
}

/// Whether a screen still asks what the card showed when a button was
/// clicked: the same words, the same answers, and the clicked one among
/// them. Two questions in a row can offer the same answers, so the answers
/// alone do not say which one is on screen.
pub fn still_asks(seen: &[String], now: &[String], choice: &Choice) -> bool {
    seen == now && read(now).1.contains(choice)
}

impl Board {
    /// Where a lane is, as the card says it: its harness, then its floor or
    /// its machine.
    fn place_of(&self, lane: &Lane) -> String {
        let place = match (&lane.under, lane.floor) {
            (Some(key), _) => Some(self.machine_label(key)),
            (None, Some(floor)) => self
                .building
                .floors
                .get(floor)
                .map(|floor| floor.name.clone()),
            (None, None) => None,
        };
        match (&lane.kind, place) {
            (Some(kind), Some(place)) => format!("{kind} · {place}"),
            (Some(kind), None) => kind.clone(),
            (None, Some(place)) => place,
            (None, None) => String::new(),
        }
    }

    /// Everything waiting on you, most urgent first: knocks at the door and
    /// questions by how long they have waited, then finished turns.
    fn tray_items(&self) -> Vec<Item> {
        let mut items: Vec<Item> = Vec::new();
        for lane in &self.lanes {
            let Some(status) = lane.live else {
                continue;
            };
            let began = lane.segments.last().map_or(0, |segment| segment.start);
            let target = self.agent_of(lane).map(|agent| agent.target.clone());
            let local = !lane.session.starts_with(MACHINE) && lane.outside.is_none();
            let (key, waited, ask) = match self.standing(lane) {
                Standing::Asking(request) => (
                    format!("door {} {}", lane.id, request.at),
                    (self.now - request.at).max(0),
                    Ask::Door {
                        socket: request.socket,
                        pane: request.pane,
                        command: request.command,
                        folder: request.cwd,
                    },
                ),
                _ if status == Status::Blocked => (
                    format!("choice {} {began}", lane.id),
                    lane.current_for(self.now),
                    Ask::Choice,
                ),
                // A reviewer's finished turn is the office's to read first,
                // and its report is the lead's.
                _ if status == Status::Done
                    && local
                    && self.reviewing.iter().any(|(pane, terminal)| {
                        *pane == lane.pane_id
                            && terminal.as_ref().is_none_or(|terminal| {
                                target
                                    .as_ref()
                                    .is_some_and(|target| target.terminal_id == *terminal)
                            })
                    }) =>
                {
                    continue;
                }
                _ if status == Status::Done => (
                    format!("report {} {began}", lane.id),
                    lane.current_for(self.now),
                    Ask::Report(
                        self.session_for(lane)
                            .and_then(|session| session.last_reply.as_deref())
                            .map(|reply| reply.lines().map(str::to_owned).collect())
                            .unwrap_or_default(),
                    ),
                ),
                _ => continue,
            };
            items.push(Item {
                key,
                lane: Some(lane.id.clone()),
                target,
                local,
                outside: lane.outside.clone(),
                name: lane.desk_name(),
                place: self.place_of(lane),
                waited,
                ask,
            });
        }
        // A knock from a pane that isn't a session here still wants an answer.
        let strays = self.strays().into_iter().map(|(_, request)| {
            let folder = std::path::Path::new(&request.cwd).file_name().map_or_else(
                || request.pane.clone(),
                |name| name.to_string_lossy().into_owned(),
            );
            Item {
                key: format!("knock {} {} {}", request.socket, request.pane, request.at),
                lane: None,
                target: None,
                local: true,
                outside: None,
                name: folder,
                place: request.tool.clone(),
                waited: (self.now - request.at).max(0),
                ask: Ask::Door {
                    socket: request.socket.clone(),
                    pane: request.pane.clone(),
                    command: request.command.clone(),
                    folder: request.cwd.clone(),
                },
            }
        });
        // Among the knocks and questions, strays keep their turn by wait.
        let urgent = items
            .iter()
            .position(|item| matches!(item.ask, Ask::Report(_)))
            .unwrap_or(items.len());
        let reports = items.split_off(urgent);
        items.extend(strays);
        items.sort_by_key(|item| -item.waited);
        items.extend(reports);
        items
    }

    /// Look again at what is waiting. Called whenever the sessions or the
    /// door change.
    pub(super) fn sync_tray(&mut self) {
        // herdr did not answer. That says nothing about who waits, and it
        // must not make every ask look new once herdr answers again.
        if self.feed.agents.is_none() && !self.tray.items.is_empty() {
            return;
        }
        let items = self.tray_items();
        self.tray.sync(items, self.now);
    }

    /// The card is open: something waits and it was not closed.
    #[cfg(test)]
    pub fn tray_open(&self) -> bool {
        self.tray.open
    }

    /// The card is on screen, so Esc closes it and its screen is worth
    /// reading. An open card is not drawn in a pane too small for it.
    pub fn tray_drawn(&self) -> bool {
        self.tray.open && self.tray.rect.is_some()
    }

    /// How many things wait on you, put off or not.
    pub fn tray_count(&self) -> usize {
        self.tray.items.len()
    }

    /// Whether a click here lands on the card.
    pub fn over_tray(&self, column: u16, row: u16) -> bool {
        self.tray
            .rect
            .is_some_and(|rect| rect.contains(ratatui::layout::Position::new(column, row)))
    }

    /// The session whose screen the card needs read: the one on it, when it
    /// shows a question with choices and its pane is on this machine.
    pub fn tray_screen(&self) -> Option<(String, AgentTarget)> {
        if !self.tray.open {
            return None;
        }
        let item = self.tray.shown()?;
        if !item.local || item.ask != Ask::Choice {
            return None;
        }
        Some((item.key.clone(), item.target.clone()?))
    }

    /// The card shows a question whose screen has not been read yet.
    pub fn tray_unread(&self) -> bool {
        self.tray_screen().is_some() && self.tray.question().is_none()
    }

    /// What that session's screen shows now.
    pub fn set_tray_question(&mut self, key: String, lines: Vec<String>) {
        // A read that was asked for before the card moved on is about
        // another session. The card asks again for the one it shows.
        if self.tray.showing.as_ref() != Some(&key) {
            return;
        }
        let seen = self
            .tray
            .question
            .as_ref()
            .filter(|(old, _)| *old == key)
            .map(|(_, seen)| seen);
        let asked = read(&lines).1;
        let other = seen.is_none_or(|seen| read(seen).1 != asked);
        // Other answers than a moment ago are other buttons.
        if other {
            self.tray.changed = Some(Instant::now());
        }
        // A new menu on the same screen is the next question, and it gets
        // its buttons. A screen that only moved on is the session carrying
        // on: the card says the answer went out until herdr says so too.
        if other && !asked.is_empty() {
            self.tray.sent = None;
        }
        self.tray.question = Some((key, lines));
    }

    /// The answer did not go out: the buttons are live again.
    pub fn tray_unsent(&mut self) {
        self.tray.sent = None;
    }

    /// Point the card at a session, when the card is open: `Tab` walks you
    /// to the next one waiting, and the card comes along.
    pub(super) fn tray_follow(&mut self, lane: &str) {
        if !self.tray.open {
            return;
        }
        if let Some(item) = self
            .tray
            .items
            .iter()
            .find(|item| item.lane.as_deref() == Some(lane))
        {
            self.tray.later.remove(&item.key);
            self.tray.touched = true;
            self.tray.showing = Some(item.key.clone());
            self.tray.changed = Some(Instant::now());
        }
    }

    /// Light the desk the card is about, so you walk to it.
    fn tray_select(&mut self) {
        if let Some(lane) = self.tray.shown().and_then(|item| item.lane.clone()) {
            self.select(Selected::Lane(lane));
        }
    }

    /// Start a message to the session on the card.
    fn tray_talk(&mut self, choosing: bool) {
        let Some(item) = self.tray.shown().cloned() else {
            return;
        };
        let (Some(target), true) = (item.target, item.local) else {
            self.notice = Some("Messages go to sessions on this machine.".into());
            return;
        };
        let lines = match item.ask {
            Ask::Report(lines) if !choosing => lines,
            _ => Vec::new(),
        };
        self.pending = Some(Pending::Talk(Talk {
            target,
            name: item.name,
            choosing,
            lines,
            text: String::new(),
        }));
    }

    /// A button on the card, or the key that opens it.
    pub fn tray_act(&mut self, act: Act) -> Outcome {
        self.tray.touched = true;
        if act == Act::Toggle {
            if self.tray_drawn() {
                self.tray.open = false;
            } else if self.tray.open && self.pending.is_none() {
                self.notice = Some(
                    "This pane is too small for the card. m answers the selected session.".into(),
                );
            } else if self.tray.items.is_empty() {
                self.notice = Some("Nothing is waiting on you.".into());
            } else {
                // Asking for the tray brings back what was put off.
                self.tray.later.clear();
                self.tray.open = true;
                self.sync_tray();
                self.tray_select();
            }
            return Outcome::Stay;
        }
        let Some(item) = self.tray.shown().cloned() else {
            return Outcome::Stay;
        };
        let unsettled = self
            .tray
            .changed
            .is_some_and(|at| at.elapsed() < self.tray.settle);
        if unsettled && !matches!(act, Act::Close | Act::Later | Act::Next) {
            self.notice = Some("The card had just changed. Click again if you meant it.".into());
            return Outcome::Stay;
        }
        match act {
            Act::Toggle => {}
            Act::Close => self.tray.open = false,
            Act::Later => {
                self.tray.later.insert(item.key);
                self.tray.showing = None;
                self.sync_tray();
            }
            Act::Next => {
                let visible = self.tray.visible();
                let at = visible
                    .iter()
                    .position(|other| other.key == item.key)
                    .map_or(0, |at| (at + 1) % visible.len().max(1));
                let next = visible.get(at).map(|next| next.key.clone());
                self.tray.showing = next;
                self.tray.changed = Some(Instant::now());
                self.tray_select();
            }
            Act::Pick(choice) => {
                let (Some(target), true) = (item.target, item.local) else {
                    return Outcome::Stay;
                };
                let seen = self.tray.question().map(<[String]>::to_vec);
                let Some(seen) = seen else {
                    return Outcome::Stay;
                };
                self.tray.sent = Some((item.key.clone(), choice.label.clone(), self.now));
                self.tray_select();
                return Outcome::Choose {
                    item: item.key,
                    target,
                    choice,
                    seen,
                };
            }
            Act::Keys => {
                self.tray_select();
                self.tray_talk(true);
            }
            Act::Reply => {
                self.tray_select();
                self.tray_talk(false);
            }
            Act::LetIn | Act::Refuse => {
                let Ask::Door { socket, pane, .. } = item.ask else {
                    return Outcome::Stay;
                };
                self.tray_select();
                return Outcome::Door(if act == Act::LetIn {
                    Answer::LetIn { socket, pane }
                } else {
                    Answer::Refuse { socket, pane }
                });
            }
            Act::Open if item.outside.is_some() => {
                self.tray_select();
                return self.open();
            }
            Act::Open => {
                if let Some(target) = item.target {
                    return Outcome::Jump(target);
                }
            }
        }
        Outcome::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn a_menu_under_the_cursor_becomes_buttons() {
        let (question, choices) = read(&lines(
            "Bash command\npnpm db:migrate\nDo you want to proceed?\n❯ 1. Yes\n2. Yes, and don't ask again\n3. No, and say what to do (esc)\nEsc to cancel",
        ));
        assert_eq!(
            question,
            lines("Bash command\npnpm db:migrate\nDo you want to proceed?\nEsc to cancel")
        );
        let said: Vec<(&str, &str)> = choices
            .iter()
            .map(|choice| (choice.key.as_str(), choice.label.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                ("1", "Yes"),
                ("2", "Yes, and don't ask again"),
                ("3", "No, and say what to do (esc)")
            ]
        );
    }

    #[test]
    fn a_numbered_plan_without_a_cursor_is_not_a_menu() {
        let screen = lines("Here is the plan:\n1. Drop the table\n2. Recreate it\nProceed? (y/n)");
        let (question, choices) = read(&screen);
        assert!(choices.is_empty());
        assert_eq!(question, screen);
    }

    #[test]
    fn the_menu_is_the_last_numbered_run_and_keeps_what_each_answer_adds() {
        let (question, choices) = read(&lines(
            "1. read the schema\n2. write the migration\nWhich database?\n› 1. Staging\nthe copy from last night\n2. Production\nthe live one\nEnter to select",
        ));
        assert_eq!(
            question,
            lines("1. read the schema\n2. write the migration\nWhich database?\nEnter to select")
        );
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0].label, "Staging");
        assert_eq!(choices[0].more, "the copy from last night");
        // Each answer has one line under it, so the last one has too. What
        // follows that is the screen's hint.
        assert_eq!(choices[1].more, "the live one");
    }

    #[test]
    fn a_numbered_list_that_is_quoted_or_bulleted_is_not_a_menu() {
        // A `>` quotes what you typed and a `●` starts a reply. Neither is
        // a cursor, and a menu further up is not used in place of the
        // numbered lines at the bottom.
        for screen in [
            "> 1. fix the login bug\n2. add tests\nAllow this command?\n▌1. Yes\n2. No",
            "● 1. Drop the table\n2. Recreate it\nProceed? (y/n)",
            "❯ 1. Yes\n2. No\nThen:\n1. Drop the table\n2. Recreate it",
        ] {
            let (question, choices) = read(&lines(screen));
            assert!(choices.is_empty(), "{screen}");
            assert_eq!(question, lines(screen));
        }
    }

    #[test]
    fn numbered_lines_with_work_under_them_are_not_a_menu() {
        // What you typed stays on screen with the cursor of the line it was
        // typed on. Under a menu there is a hint or two, never this much.
        let typed = "› 1. tidy the imports\n2. run the tests\n• Reading main.rs\n• Reading lib.rs\n• Running cargo test\nAllow cargo test? (y/n)";
        assert!(read(&lines(typed)).1.is_empty());
        let menu = "Which one?\n› 1. Staging\n2. Production\nEnter to select\nEsc to cancel";
        assert_eq!(read(&lines(menu)).1.len(), 2);
    }

    #[test]
    fn the_question_is_cut_out_of_the_screen_it_is_on() {
        let framed = "\
some earlier output
╭──────────────────────────────╮
│ Bash command                 │
│                              │
│   docker compose up -d       │
│ Do you want to proceed?      │
│ ❯ 1. Yes                     │
│   2. No                      │
╰──────────────────────────────╯
";
        assert_eq!(
            block(framed, 50),
            [
                "Bash command",
                "docker compose up -d",
                "Do you want to proceed?",
                "❯ 1. Yes",
                "2. No"
            ]
        );
        let ruled = "\
● Edit(deploy.sh)
────────────────────────────────
 Bash command
   ./deploy.sh staging
 Do you want to proceed?
 ❯ 1. Yes
   2. No
 Esc to cancel
";
        assert_eq!(block(ruled, 50).len(), 6);
        assert_eq!(block(ruled, 50)[0], "Bash command");
        // A rule inside the question does not cut the menu in two.
        let divided = "\
● Reading the schema
────────────────────────────────
 Which database?
 ❯ 1. Staging
   2. Production
   3. Both
────────────────────────────────
   4. Chat about this
 Enter to select · Esc to cancel
";
        let cut = block(divided, 50);
        assert_eq!(cut[0], "Which database?");
        assert_eq!(read(&cut).1.len(), 4);
        // Nor does the box you type in, under the menu.
        let boxed_input = "\
● Reading the schema
Which database?
› 1. Staging
  2. Production
╭──────────────────────────────╮
│ >                            │
│                              │
╰──────────────────────────────╯
";
        let cut = block(boxed_input, 50);
        assert_eq!(read(&cut).1.len(), 2, "{cut:?}");
        // Two status lines under a frame are not the question either.
        let status = "\
╭──────────────────────────────╮
│ Do you want to proceed?      │
│ ❯ 1. Yes                     │
│   2. No                      │
╰──────────────────────────────╯
  ? for shortcuts
  auto-accept off
";
        assert_eq!(read(&block(status, 50)).1.len(), 2);
        // No menu: what is under the last rule with something to read.
        let plain = "● Bash(ls)\n────────────\nAllow this?\n(y/n)";
        assert_eq!(block(plain, 50), ["Allow this?", "(y/n)"]);
        // Nothing drawn around it: the last lines.
        assert_eq!(block("one\ntwo\nthree", 2), ["two", "three"]);
    }

    #[test]
    fn a_click_counts_only_while_the_screen_asks_what_the_card_showed() {
        let edit_a = lines("Edit file a.rs\nDo you want to make this edit?\n❯ 1. Yes\n2. No");
        let edit_b = lines("Edit file b.rs\nDo you want to make this edit?\n❯ 1. Yes\n2. No");
        let yes = Choice {
            key: "1".into(),
            label: "Yes".into(),
            more: String::new(),
        };
        assert!(still_asks(&edit_a, &edit_a, &yes));
        // The same answers under another question are another question.
        assert!(!still_asks(&edit_a, &edit_b, &yes));
        // An answer the screen does not offer is never sent.
        let maybe = Choice {
            key: "3".into(),
            label: "Maybe".into(),
            more: String::new(),
        };
        assert!(!still_asks(&edit_a, &edit_a, &maybe));
        let moved_on = lines("Edit file a.rs\nWorking…");
        assert!(!still_asks(&edit_a, &moved_on, &yes));
    }

    #[test]
    fn numbers_out_of_order_end_the_menu() {
        let (_, choices) = read(&lines("❯ 1. Yes\n3. Maybe\n2. No"));
        assert!(choices.is_empty());
    }
}
