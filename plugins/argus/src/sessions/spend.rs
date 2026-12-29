//! What sessions spend: the tokens each one used, read from its transcript
//! and kept by day, and what those tokens cost at API list prices.
//!
//! A subscription bills a flat fee, so this is what the usage would have cost
//! on the API and not an invoice. It is the one number that compares sessions,
//! projects and floors across harnesses.
//!
//! | Harness | Where the usage is | What counts |
//! | --- | --- | --- |
//! | Claude Code | Each reply's `usage`, in the session's transcript and in each of its agents' | Every reply once, even when a resumed session's transcript repeats it |
//! | Codex | Running totals in `token_count` events | What the total grew by |
//! | Cursor | Assistant usage, when present | Explicit usage only |
//!
//! The ledger holds tokens, not dollars, so a changed price list reprices the
//! history without reading a transcript again. It is saved to `spend.json` in
//! the plugin state directory: the history is there on the next start, and a
//! transcript moved to the Trash keeps what it spent.

use super::{Provider, Session, local_day, parse_rfc3339};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Days of history kept.
pub const KEEP_DAYS: i64 = 365;

/// A session written this recently has its agents' transcripts looked for on
/// every pass; older ones were found when the ledger first saw them.
const ACTIVE_SECS: i64 = 2 * 86_400;
const VERSION: u32 = 1;

/// USD per million tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    /// None: 1.25 × input for the five-minute cache, 2 × input for the hour.
    pub cache_write_5m: Option<f64>,
    pub cache_write_1h: Option<f64>,
    /// Fast mode's input and output prices, where the model has one.
    pub fast: Option<(f64, f64)>,
    pub search_usd: Option<f64>,
    /// A prompt over this many tokens pays these input, output and cache-read
    /// prices instead.
    pub long: Option<(u64, f64, f64, f64)>,
}

pub const fn price(input: f64, output: f64, cache_read: f64) -> Price {
    Price {
        input,
        output,
        cache_read,
        cache_write_5m: None,
        cache_write_1h: None,
        search_usd: None,
        fast: None,
        long: None,
    }
}

const fn fast(base: Price, input: f64, output: f64) -> Price {
    Price {
        fast: Some((input, output)),
        ..base
    }
}

const fn long(base: Price, over: u64, input: f64, output: f64, cache_read: f64) -> Price {
    Price {
        long: Some((over, input, output, cache_read)),
        ..base
    }
}

/// OpenAI prices a prompt over this many tokens at its long-context rates.
const GPT_LONG: u64 = 272_000;

/// Update this date when reviewing the built-in rates below.
const PRICE_LIST_DATE: &str = "2026-12-11";

pub fn price_reminder(now: i64) -> Option<String> {
    let (cutoff, _) = local_day(now - 90 * 86_400);
    (cutoff.as_str() >= PRICE_LIST_DATE).then(|| format!(
        "Built-in prices date from {PRICE_LIST_DATE}. Check rates or override them under [[prices]]."
    ))
}

/// API list prices, checked against
/// platform.claude.com/docs/en/about-claude/pricing and the standard tier of
/// developers.openai.com/api/docs/pricing. A building file adds to these or
/// replaces them under `[[prices]]`.
const LIST: &[(&str, Price)] = &[
    ("claude-fable-5-2", fast(price(8.0, 40.0, 0.20), 16.0, 80.0)),
    (
        "claude-mythos-5-2",
        fast(price(8.0, 40.0, 0.20), 16.0, 80.0),
    ),
    ("claude-fable-5-1", price(10.0, 50.0, 0.25)),
    ("claude-mythos-5-1", price(10.0, 50.0, 0.25)),
    ("claude-fable-5", price(10.0, 50.0, 1.0)),
    ("claude-mythos-5", price(10.0, 50.0, 1.0)),
    ("claude-opus-5-5", fast(price(4.0, 20.0, 0.20), 8.0, 40.0)),
    ("claude-opus-5", fast(price(5.0, 25.0, 0.50), 10.0, 50.0)),
    ("claude-opus-4-8", price(5.0, 25.0, 0.50)),
    ("claude-opus-4-7", price(5.0, 25.0, 0.50)),
    ("claude-opus-4-6", price(5.0, 25.0, 0.50)),
    ("claude-opus-4-5", price(5.0, 25.0, 0.50)),
    ("claude-opus-4-1", price(15.0, 75.0, 1.50)),
    ("claude-opus-4", price(15.0, 75.0, 1.50)),
    ("claude-sonnet-5-5", price(2.0, 10.0, 0.10)),
    ("claude-sonnet-5", price(2.0, 10.0, 0.20)),
    ("claude-sonnet-4-6", price(3.0, 15.0, 0.30)),
    ("claude-sonnet-4-5", price(3.0, 15.0, 0.30)),
    ("claude-sonnet-4", price(3.0, 15.0, 0.30)),
    (
        "claude-haiku-5-5",
        long(price(0.10, 0.50, 0.01), 100_000, 0.50, 2.50, 0.05),
    ),
    ("claude-haiku-4-5", price(1.0, 5.0, 0.10)),
    (
        "gpt-6.2-astra",
        long(price(8.0, 40.0, 0.40), GPT_LONG, 16.0, 60.0, 0.80),
    ),
    (
        "gpt-6.2-sol",
        long(price(2.0, 10.0, 0.10), GPT_LONG, 4.0, 15.0, 0.20),
    ),
    (
        "gpt-6.1-sol",
        long(price(2.0, 10.0, 0.10), GPT_LONG, 4.0, 15.0, 0.20),
    ),
    (
        "gpt-6.1-terra",
        long(price(1.0, 5.0, 0.05), GPT_LONG, 2.0, 7.5, 0.10),
    ),
    (
        "gpt-6-astra",
        long(price(10.0, 50.0, 1.0), GPT_LONG, 20.0, 75.0, 2.0),
    ),
    (
        "gpt-6-sol",
        long(price(2.0, 10.0, 0.20), GPT_LONG, 4.0, 15.0, 0.40),
    ),
    (
        "gpt-6-luna",
        long(price(0.10, 0.50, 0.01), GPT_LONG, 0.20, 0.75, 0.02),
    ),
];

/// Tokens of each kind the API prices differently.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    /// Input not served from cache.
    #[serde(default)]
    pub input: u64,
    #[serde(default)]
    pub cache_read: u64,
    #[serde(default)]
    pub cache_write_5m: u64,
    #[serde(default)]
    pub cache_write_1h: u64,
    #[serde(default)]
    pub output: u64,
    #[serde(default)]
    pub searches: u64,
}

impl Tokens {
    pub fn total(&self) -> u64 {
        self.input + self.cache_read + self.cache_write_5m + self.cache_write_1h + self.output
    }

    /// Everything the model was sent.
    fn prompt(&self) -> u64 {
        self.total() - self.output
    }

    pub fn add(&mut self, other: &Tokens) {
        self.input += other.input;
        self.cache_read += other.cache_read;
        self.cache_write_5m += other.cache_write_5m;
        self.cache_write_1h += other.cache_write_1h;
        self.output += other.output;
        self.searches += other.searches;
    }
}

/// The model a transcript names, without a date stamp: `claude-opus-4-5-20251101`,
/// `claude-opus-4-5@20251101` and `gpt-6.2-sol-2026-11-17` lose theirs.
pub fn family(model: &str) -> String {
    let model = model.to_lowercase();
    let model = model.split(['[', '@']).next().unwrap_or_default();
    let digits =
        |text: &str, len: usize| text.len() == len && text.bytes().all(|b| b.is_ascii_digit());
    let parts: Vec<&str> = model.split('-').collect();
    let keep = match parts.as_slice() {
        [.., stamp] if digits(stamp, 8) => parts.len() - 1,
        [.., year, month, day] if digits(year, 4) && digits(month, 2) && digits(day, 2) => {
            parts.len() - 3
        }
        _ => parts.len(),
    };
    parts[..keep].join("-")
}

/// The price list in force: the building file's prices, then the built-in ones.
#[derive(Clone, Debug, PartialEq)]
pub struct Prices {
    table: HashMap<String, Price>,
}

impl Default for Prices {
    fn default() -> Self {
        Prices::with(&[])
    }
}

impl Prices {
    /// The built-in list with `extra` over it, so a price from the building
    /// file replaces a built-in one for the same model. The building file
    /// cannot state a long-prompt tier and may leave fast mode out; a
    /// built-in model keeps those, so calls billed at them stay priced.
    pub fn with(extra: &[(String, Price)]) -> Prices {
        let mut table: HashMap<String, Price> = LIST
            .iter()
            .map(|(model, price)| ((*model).to_owned(), *price))
            .collect();
        for (model, price) in extra {
            let model = family(model);
            let mut price = *price;
            if let Some((_, built_in)) = LIST.iter().find(|(listed, _)| *listed == model) {
                price.long = price.long.or(built_in.long);
                price.fast = price.fast.or(built_in.fast);
            }
            table.insert(model, price);
        }
        Prices { table }
    }

    /// The price for a model. Only the listed model itself matches, with or
    /// without a date stamp: a newer one this list hasn't heard of has no
    /// price, and its tokens are said to be unpriced, not guessed at.
    #[cfg(test)]
    pub fn of(&self, model: &str) -> Option<Price> {
        self.table.get(&family(model)).copied()
    }

    /// What a call is billed as: the model, `+fast` for fast mode, `+long`
    /// for a prompt past the model's long-context mark.
    pub fn rate(&self, model: &str, fast: bool, prompt: u64) -> String {
        let mut rate = family(model);
        if fast {
            rate.push_str("+fast");
        }
        if self
            .table
            .get(&rate_model(&rate).0)
            .and_then(|price| price.long)
            .is_some_and(|(over, ..)| prompt > over)
        {
            rate.push_str("+long");
        }
        rate
    }

    pub fn missing_search_fee(&self, rate: &str, tokens: &Tokens) -> bool {
        tokens.searches > 0
            && (self
                .table
                .get(&rate_model(rate).0)
                .and_then(|price| price.search_usd)
                .is_none()
                || self.cost(rate, tokens).is_none())
    }

    /// USD for tokens billed at a rate, or None when the rate has no price.
    pub fn cost(&self, rate: &str, tokens: &Tokens) -> Option<f64> {
        let (model, fast, long) = rate_model(rate);
        let price = self.table.get(&model)?;
        let (mut input, mut output, mut read) = (price.input, price.output, price.cache_read);
        if long {
            let (_, long_input, long_output, long_read) = price.long?;
            (input, output, read) = (long_input, long_output, long_read);
        }
        if fast {
            // Cache prices keep their ratio to the input price in fast mode.
            let (fast_input, fast_output) = price.fast?;
            if input > 0. {
                read *= fast_input / input;
            }
            (input, output) = (fast_input, fast_output);
        }
        let ratio = if price.input > 0. {
            input / price.input
        } else {
            1.
        };
        let write_5m = price.cache_write_5m.map_or(input * 1.25, |p| p * ratio);
        let write_1h = price.cache_write_1h.map_or(input * 2.0, |p| p * ratio);
        Some(
            (tokens.input as f64 * input
                + tokens.cache_read as f64 * read
                + tokens.cache_write_5m as f64 * write_5m
                + tokens.cache_write_1h as f64 * write_1h
                + tokens.output as f64 * output)
                / 1e6
                + price.search_usd.unwrap_or_default() * tokens.searches as f64,
        )
    }
}

/// A rate's model, and whether it is the fast and the long-context one.
pub fn rate_model(rate: &str) -> (String, bool, bool) {
    let mut parts = rate.split('+');
    let model = parts.next().unwrap_or_default().to_owned();
    let (mut fast, mut long) = (false, false);
    for flag in parts {
        match flag {
            "fast" => fast = true,
            "long" => long = true,
            _ => {}
        }
    }
    (model, fast, long)
}

/// Day (`YYYY-MM-DD`, local) to rate to the tokens billed at it.
pub type Days = BTreeMap<String, BTreeMap<String, Tokens>>;

/// One transcript file, and how far it has been read.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Tail {
    /// The session this file belongs to: its main transcript's path.
    owner: String,
    /// Bytes read so far; always just after a newline.
    offset: u64,
    /// Codex: the model in use, and its running totals of fresh input,
    /// cached input and output at the last count.
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    tier_aware: bool,
    #[serde(default)]
    fast: bool,
    #[serde(default)]
    total: Option<(u64, u64, u64)>,
    /// Read under the current length of history. A ledger that kept fewer
    /// days dropped this file's older replies; they are counted again once.
    #[serde(default)]
    backfilled: bool,
    #[serde(default)]
    days: Days,
}

/// What the ledger knows about a session besides its tokens.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub cwd: Option<String>,
    /// The project the folder belongs to: its repository's root.
    pub project: Option<String>,
    /// `claude`, `claude work`, `codex`.
    pub harness: String,
    pub title: Option<String>,
    /// When the transcript was last written.
    pub last: i64,
}

/// One session's tokens, its agents' included.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    /// The session's main transcript.
    pub path: PathBuf,
    pub meta: Meta,
    pub days: Days,
}

/// Replies already counted. A resumed or forked session's transcript repeats
/// the replies of the one it came from, and those are one bill.
#[derive(Default)]
struct Counted {
    ids: HashSet<u64>,
    /// The same ids by the day they were first seen, so old ones can go.
    by_day: BTreeMap<String, Vec<u64>>,
    sources: HashMap<String, String>,
    attributed: HashMap<String, Tail>,
}

impl Counted {
    /// Whether this reply is new. It is remembered either way.
    fn first(&mut self, id: &str, day: &str) -> bool {
        // FNV-1a: stable across runs, unlike the standard hasher.
        let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
        if !self.ids.insert(hash) {
            return false;
        }
        self.by_day.entry(day.to_owned()).or_default().push(hash);
        true
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct Ledger {
    version: u32,
    tails: HashMap<String, Tail>,
    metas: HashMap<String, Meta>,
    seen: BTreeMap<String, Vec<u64>>,
    #[serde(skip)]
    counted: Counted,
    #[serde(skip)]
    path: Option<PathBuf>,
}

/// The project a folder belongs to: the root of its git repository, with a
/// linked worktree counted under the repository it was made from. A folder
/// outside any repository is its own project.
pub fn project_of(cwd: &Path) -> PathBuf {
    for dir in cwd.ancestors() {
        let git = dir.join(".git");
        if git.is_dir() {
            return dir.to_owned();
        }
        if git.is_file() {
            // A worktree's `.git` is a file pointing into the main repository.
            if let Ok(text) = std::fs::read_to_string(&git)
                && let Some(gitdir) = text.trim().strip_prefix("gitdir:")
                && let Some((root, _)) = gitdir.trim().split_once("/.git/worktrees/")
            {
                return PathBuf::from(root);
            }
            return dir.to_owned();
        }
    }
    cwd.to_owned()
}

/// One API call read from a transcript.
#[derive(Clone, Debug, Default, PartialEq)]
struct Call {
    model: String,
    tokens: Tokens,
    fast: bool,
    /// The size of the prompt, for models that price long ones higher.
    prompt: u64,
}

/// A Claude Code transcript line with usage: the reply's id, its time and
/// what it used.
fn claude_call(value: &Value) -> Option<(String, i64, Call)> {
    if value["type"] != "assistant" {
        return None;
    }
    let message = &value["message"];
    let usage = &message["usage"];
    let model = message["model"].as_str()?;
    // `<synthetic>` replies are written by the harness and bill nothing.
    if !usage.is_object() || model.starts_with('<') {
        return None;
    }
    let at = parse_rfc3339(value["timestamp"].as_str()?)?;
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    let write_total = n(&usage["cache_creation_input_tokens"]);
    let write_1h = n(&usage["cache_creation"]["ephemeral_1h_input_tokens"]);
    let write_5m = usage["cache_creation"]["ephemeral_5m_input_tokens"]
        .as_u64()
        .unwrap_or_else(|| write_total.saturating_sub(write_1h));
    let mut tokens = Tokens {
        input: n(&usage["input_tokens"]),
        cache_read: n(&usage["cache_read_input_tokens"]),
        cache_write_5m: write_5m,
        cache_write_1h: write_1h,
        output: n(&usage["output_tokens"]),
        searches: n(&usage["server_tool_use"]["web_search_requests"]),
    };
    let prompt = tokens.prompt();
    // The API bills steps it ran on its own, such as compacting the
    // conversation, on top of the reply. They are listed beside it.
    for step in usage["iterations"].as_array().into_iter().flatten() {
        if step["type"] != "message" {
            tokens.input += n(&step["input_tokens"]);
            tokens.cache_read += n(&step["cache_read_input_tokens"]);
            tokens.cache_write_5m += n(&step["cache_creation_input_tokens"]);
            tokens.output += n(&step["output_tokens"]);
        }
    }
    let id = format!(
        "{}:{}",
        message["id"].as_str().unwrap_or_default(),
        value["requestId"].as_str().unwrap_or_default()
    );
    Some((
        id,
        at,
        Call {
            model: model.to_owned(),
            tokens,
            fast: usage["speed"] == "fast",
            prompt,
        },
    ))
}

impl Tail {
    fn record(&mut self, day: String, call: &Call, prices: &Prices) {
        if call.tokens.total() == 0 && call.tokens.searches == 0 {
            return;
        }
        self.days
            .entry(day)
            .or_default()
            .entry(prices.rate(&call.model, call.fast, call.prompt))
            .or_default()
            .add(&call.tokens);
    }

    /// Returns whether the line was counted. `known_only` leaves out a reply
    /// without an id, which can't be told from one already counted.
    fn claude_line(
        &mut self,
        line: &str,
        counted: &mut Counted,
        prices: &Prices,
        known_only: bool,
    ) -> bool {
        if !line.contains("\"usage\"") {
            return false;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return false;
        };
        let Some((id, at, call)) = claude_call(&value) else {
            return false;
        };
        if known_only && id == ":" {
            return false;
        }
        let day = local_day(at).0;
        // One reply is logged on several lines, and again in every transcript
        // resumed from this one.
        if id == ":" || counted.first(&id, &day) {
            // A resumed transcript can be newer OR older than its source.
            if let Some(owner) = value["sessionId"]
                .as_str()
                .and_then(|id| counted.sources.get(id))
                && owner != &self.owner
            {
                counted
                    .attributed
                    .entry(owner.clone())
                    .or_default()
                    .record(day, &call, prices);
            } else {
                self.record(day, &call, prices);
            }
            return true;
        }
        false
    }

    /// Count again the part of a Claude transcript that was already read.
    /// A reply that is still in the ledger is known by its id and skipped,
    /// so only replies from days an earlier, shorter history dropped come
    /// back. Returns whether any did.
    fn backfill(&mut self, file: &std::fs::File, counted: &mut Counted, prices: &Prices) -> bool {
        let mut reader = BufReader::with_capacity(1 << 20, file.take(self.offset));
        let mut line = Vec::new();
        let mut found = false;
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if let Ok(text) = std::str::from_utf8(&line) {
                        found |= self.claude_line(text, counted, prices, true);
                    }
                }
            }
        }
        found
    }

    fn cursor_line(&mut self, line: &str, prices: &Prices) {
        if !line.contains("\"usage\"") {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let msg = if value["message"].is_object() {
            &value["message"]
        } else {
            &value
        };
        if value["role"] != "assistant"
            && msg["role"] != "assistant"
            && value["type"] != "assistant"
        {
            return;
        }
        let Some(at) = value["timestamp"].as_str().and_then(parse_rfc3339) else {
            return;
        };
        let usage = &msg["usage"];
        let cache = usage["cached_tokens"].as_u64().unwrap_or_default();
        let tokens = Tokens {
            input: usage["input_tokens"]
                .as_u64()
                .unwrap_or_default()
                .saturating_sub(cache),
            output: usage["output_tokens"].as_u64().unwrap_or_default(),
            cache_read: cache,
            ..Tokens::default()
        };
        self.record(
            local_day(at).0,
            &Call {
                model: msg["model"].as_str().unwrap_or("cursor").to_owned(),
                prompt: tokens.prompt(),
                tokens,
                ..Call::default()
            },
            prices,
        );
    }

    fn codex_line(&mut self, line: &str, prices: &Prices) {
        let counts = line.contains("\"token_count\"");
        if !counts && !line.contains("\"turn_context\"") {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let payload = &value["payload"];
        if value["type"] == "turn_context" {
            self.fast = matches!(payload["service_tier"].as_str(), Some("fast" | "priority"));
            if let Some(model) = payload["model"].as_str() {
                self.model = Some(model.to_owned());
            }
            return;
        }
        let info = &payload["info"];
        let total = &info["total_token_usage"];
        if value["type"] != "event_msg" || payload["type"] != "token_count" || !total.is_object() {
            return;
        }
        let n = |key: &str| total[key].as_u64().unwrap_or(0);
        let cached = n("cached_input_tokens");
        // Codex counts cached input inside `input_tokens`.
        let now = (
            n("input_tokens").saturating_sub(cached),
            cached,
            n("output_tokens"),
        );
        // A total that went down is a fresh count: it starts again from zero.
        let before = self
            .total
            .filter(|before| before.0 <= now.0 && before.1 <= now.1 && before.2 <= now.2)
            .unwrap_or((0, 0, 0));
        self.total = Some(now);
        let Some(at) = value["timestamp"].as_str().and_then(parse_rfc3339) else {
            return;
        };
        let tokens = Tokens {
            input: now.0 - before.0,
            cache_read: now.1 - before.1,
            output: now.2 - before.2,
            ..Tokens::default()
        };
        let call = Call {
            model: self.model.clone().unwrap_or_else(|| "codex".into()),
            prompt: info["last_token_usage"]["input_tokens"]
                .as_u64()
                .unwrap_or_else(|| tokens.prompt()),
            tokens,
            fast: match info["service_tier"]
                .as_str()
                .or_else(|| payload["service_tier"].as_str())
            {
                Some(tier) => matches!(tier, "fast" | "priority"),
                None => self.fast,
            },
        };
        self.record(local_day(at).0, &call, prices);
    }

    /// Read whole lines appended since the last read. Returns whether any were.
    fn read(
        &mut self,
        path: &Path,
        provider: Provider,
        counted: &mut Counted,
        prices: &Prices,
    ) -> bool {
        let Ok(mut file) = std::fs::File::open(path) else {
            return false;
        };
        let size = file.metadata().map_or(0, |meta| meta.len());
        // Re-read Codex totals once when upgrading a ledger that did not
        // distinguish service tiers. Missing files keep their last totals.
        let upgrade = provider == Provider::Codex && !self.tier_aware;
        self.tier_aware = true;
        let backfill = provider == Provider::Claude
            && !self.backfilled
            && self.offset > 0
            && size >= self.offset;
        self.backfilled = true;
        if size < self.offset || upgrade {
            // Rewritten from scratch: it is read again from the top. Replies
            // already counted stay counted once.
            self.offset = 0;
            self.model = None;
            self.fast = false;
            self.total = None;
            if provider != Provider::Claude {
                self.days.clear();
            }
        }
        // Said to have read something even when nothing came back, so the
        // ledger is saved and the pass isn't repeated.
        let mut read = backfill;
        if backfill {
            self.backfill(&file, counted, prices);
        }
        if size == self.offset || file.seek(SeekFrom::Start(self.offset)).is_err() {
            return read;
        }
        let mut reader = BufReader::with_capacity(1 << 20, file);
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if line.last() != Some(&b'\n') => break, // half a line: next time
                Ok(bytes) => {
                    self.offset += bytes as u64;
                    read = true;
                    let Ok(text) = std::str::from_utf8(&line) else {
                        continue;
                    };
                    match provider {
                        Provider::Claude => {
                            self.claude_line(text, counted, prices, false);
                        }
                        Provider::Codex => self.codex_line(text, prices),
                        Provider::Cursor => self.cursor_line(text, prices),
                    }
                }
            }
        }
        read
    }
}

/// A Claude session's agents write their own transcripts beside it, and their
/// usage is only there.
fn agent_files(session: &Session) -> Vec<PathBuf> {
    if session.provider != Provider::Claude {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut dirs = vec![session.path.with_extension("").join("subagents")];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => dirs.push(path),
                Ok(kind)
                    if kind.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") =>
                {
                    found.push(path)
                }
                _ => {}
            }
        }
    }
    found.sort();
    found
}

impl Ledger {
    /// The ledger saved at `path`, or an empty one.
    pub fn load(path: PathBuf) -> Ledger {
        let mut ledger: Ledger = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .filter(|ledger: &Ledger| ledger.version == VERSION)
            .unwrap_or_default();
        ledger.version = VERSION;
        ledger.counted = Counted {
            ids: ledger.seen.values().flatten().copied().collect(),
            by_day: std::mem::take(&mut ledger.seen),
            ..Counted::default()
        };
        ledger.path = Some(path);
        ledger
    }

    pub fn save(&mut self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        self.seen = std::mem::take(&mut self.counted.by_day);
        let text = serde_json::to_vec(self);
        self.counted.by_day = std::mem::take(&mut self.seen);
        let tmp = path.with_extension(format!("json.tmp{}", std::process::id()));
        if let Ok(text) = text
            && std::fs::write(&tmp, text).is_ok()
        {
            let _ = std::fs::rename(tmp, path);
        }
    }

    /// Read what the transcripts gained since the last pass. Returns whether
    /// anything changed. The first pass reads one year of history; later
    /// ones read only what was appended.
    pub fn update(&mut self, sessions: &[Session], prices: &Prices, now: i64) -> bool {
        let mut changed = false;
        let horizon = now - KEEP_DAYS * 86_400;
        // Prefer an explicit sessionId. For old logs without one, the
        // oldest available transcript still wins the tie.
        let mut ordered: Vec<&Session> = sessions
            .iter()
            .filter(|session| session.modified >= horizon)
            .collect();
        ordered.sort_by(|a, b| (a.modified, &a.path).cmp(&(b.modified, &b.path)));
        self.counted.sources = ordered
            .iter()
            .filter(|s| s.provider == Provider::Claude)
            .map(|s| (s.id.clone(), s.path.to_string_lossy().into_owned()))
            .collect();
        for session in ordered {
            let owner = session.path.to_string_lossy().into_owned();
            // A session the ledger hasn't read, or read under a shorter
            // history, has its agents' transcripts looked for as well.
            let settled = self.tails.get(&owner).is_some_and(|tail| tail.backfilled);
            let mut files = vec![session.path.clone()];
            if !settled || session.modified >= now - ACTIVE_SECS {
                files.extend(agent_files(session));
            }
            for file in files {
                let tail = self
                    .tails
                    .entry(file.to_string_lossy().into_owned())
                    .or_insert_with(|| Tail {
                        owner: owner.clone(),
                        ..Tail::default()
                    });
                changed |= tail.read(&file, session.provider, &mut self.counted, prices);
            }
            let meta = self.metas.entry(owner).or_default();
            if meta.cwd != session.cwd {
                meta.project = session
                    .cwd
                    .as_deref()
                    .map(|cwd| project_of(Path::new(cwd)).to_string_lossy().into_owned());
                meta.cwd.clone_from(&session.cwd);
                changed = true;
            }
            let title = session
                .last_prompt
                .clone()
                .or_else(|| session.title.clone());
            if meta.title != title || meta.last != session.modified {
                meta.title = title;
                meta.last = session.modified;
                meta.harness = session.agent();
                changed = true;
            }
        }
        for (owner, extra) in self.counted.attributed.drain() {
            if let Some(origin) = self.tails.get_mut(&owner) {
                for (day, rates) in extra.days {
                    let into = origin.days.entry(day).or_default();
                    for (rate, tokens) in rates {
                        into.entry(rate).or_default().add(&tokens);
                    }
                }
            }
        }
        // Forget days past the horizon, and files that have none left.
        let first_day = local_day(horizon).0;
        for tail in self.tails.values_mut() {
            let before = tail.days.len();
            tail.days.retain(|day, _| *day >= first_day);
            changed |= tail.days.len() != before;
        }
        for (_, ids) in self.counted.by_day.extract_if(..first_day, |_, _| true) {
            for id in ids {
                self.counted.ids.remove(&id);
            }
        }
        let live: HashSet<&str> = sessions
            .iter()
            .filter_map(|session| session.path.to_str())
            .collect();
        self.tails
            .retain(|_, tail| !tail.days.is_empty() || live.contains(tail.owner.as_str()));
        let owners: HashSet<&str> = self
            .tails
            .values()
            .map(|tail| tail.owner.as_str())
            .collect();
        self.metas
            .retain(|owner, _| owners.contains(owner.as_str()));
        changed
    }

    /// Every session's tokens, its agents' included.
    pub fn accounts(&self) -> Vec<Account> {
        let mut days: HashMap<&str, Days> = HashMap::new();
        for tail in self.tails.values() {
            let account = days.entry(tail.owner.as_str()).or_default();
            for (day, rates) in &tail.days {
                let into = account.entry(day.clone()).or_default();
                for (rate, tokens) in rates {
                    into.entry(rate.clone()).or_default().add(tokens);
                }
            }
        }
        let mut accounts: Vec<Account> = days
            .into_iter()
            .filter(|(_, days)| !days.is_empty())
            .map(|(owner, days)| Account {
                path: PathBuf::from(owner),
                meta: self.metas.get(owner).cloned().unwrap_or_default(),
                days,
            })
            .collect();
        accounts.sort_by(|a, b| a.path.cmp(&b.path));
        accounts
    }
}

/// `$0.42`, `$41.20`, `$1,204.10`.
pub fn money(amount: f64) -> String {
    let cents = (amount.max(0.0) * 100.0).round() as u64;
    let whole = (cents / 100).to_string();
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("${grouped}.{:02}", cents % 100)
}

/// `950`, `12k`, `1.2M`.
pub fn format_tokens(tokens: u64) -> String {
    match tokens {
        0..=999 => tokens.to_string(),
        1_000..=999_999 => format!("{}k", tokens / 1000),
        _ => format!("{:.1}M", tokens as f64 / 1e6),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn session(provider: Provider, path: PathBuf, modified: i64) -> Session {
        Session {
            provider,
            id: "s".into(),
            path,
            cwd: Some("/w/shop".into()),
            title: Some("Fix the returns flow".into()),
            last_prompt: None,
            last_reply: None,
            modified,
            project: String::new(),
            size: 0,
            profile: String::new(),
            at_work: None,
            evidence: Default::default(),
        }
    }

    fn root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("argus-spend-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    fn claude_line(id: &str, at: &str, model: &str, output: u64) -> String {
        format!(
            "{{\"type\":\"assistant\",\"timestamp\":\"{at}\",\"requestId\":\"r-{id}\",\"message\":{{\"id\":\"{id}\",\"model\":\"{model}\",\"usage\":{{\"input_tokens\":0,\"output_tokens\":{output}}}}}}}\n"
        )
    }

    /// What an account cost in all, and the tokens no price covered.
    fn cost(account: &Account, prices: &Prices) -> (f64, u64) {
        let (mut cost, mut unpriced) = (0.0, 0);
        for rates in account.days.values() {
            for (rate, tokens) in rates {
                match prices.cost(rate, tokens) {
                    Some(amount) => cost += amount,
                    None => unpriced += tokens.total(),
                }
            }
        }
        (cost, unpriced)
    }

    #[test]
    fn old_price_lists_prompt_a_review() {
        let reviewed = parse_rfc3339(&format!("{PRICE_LIST_DATE}T12:00:00Z")).expect("date");
        assert!(price_reminder(reviewed).is_none());
        let reminder = price_reminder(reviewed + 91 * 86_400).expect("old rates");
        assert!(reminder.contains(PRICE_LIST_DATE));
    }

    #[test]
    fn a_building_price_for_a_listed_model_keeps_its_long_and_fast_tiers() {
        let listed = Prices::default();
        let (long_model, long) = LIST
            .iter()
            .find_map(|(model, price)| price.long.map(|long| (*model, long)))
            .expect("a model with a long-prompt tier");
        let (fast_model, fast) = LIST
            .iter()
            .find_map(|(model, price)| price.fast.map(|fast| (*model, fast)))
            .expect("a model with a fast tier");
        // The building file restates a price only to add a search fee.
        let restated = |model: &str| {
            let base = listed.of(model).expect("listed");
            (
                model.to_owned(),
                Price {
                    search_usd: Some(10.0),
                    ..price(base.input, base.output, base.cache_read)
                },
            )
        };
        let prices = Prices::with(&[restated(long_model), restated(fast_model)]);
        assert_eq!(prices.of(long_model).and_then(|p| p.long), Some(long));
        assert_eq!(prices.of(fast_model).and_then(|p| p.fast), Some(fast));
        assert_eq!(prices.of(long_model).and_then(|p| p.search_usd), Some(10.0));
        // A prompt past the mark is still priced, at the long rates.
        let tokens = Tokens {
            input: 1_000_000,
            ..Tokens::default()
        };
        let rate = prices.rate(long_model, false, long.0 + 1);
        assert!(rate.ends_with("+long"), "{rate}");
        assert_eq!(prices.cost(&rate, &tokens), Some(long.1));
        // A fast price the building file states wins over the listed one.
        let stated = (
            fast_model.to_owned(),
            Price {
                fast: Some((1.0, 2.0)),
                ..price(1.0, 1.0, 0.1)
            },
        );
        assert_eq!(
            Prices::with(&[stated]).of(fast_model).and_then(|p| p.fast),
            Some((1.0, 2.0))
        );
        // A model the list has not heard of gets exactly what the file says.
        let unknown = ("brand-new-model".to_owned(), price(1.0, 2.0, 0.1));
        assert_eq!(
            Prices::with(&[unknown]).of("brand-new-model"),
            Some(price(1.0, 2.0, 0.1))
        );
    }

    #[test]
    fn only_the_listed_model_itself_has_its_price() {
        let prices = Prices::default();
        assert_eq!(prices.of("claude-opus-5-5").map(|p| p.input), Some(4.0));
        assert_eq!(prices.of("claude-opus-5").map(|p| p.input), Some(5.0));
        // A date stamp is the same model.
        assert_eq!(
            prices.of("claude-opus-4-5-20251101").map(|p| p.output),
            Some(25.0)
        );
        assert_eq!(
            prices.of("claude-haiku-4-5@20251001").map(|p| p.input),
            Some(1.0)
        );
        assert_eq!(family("gpt-6.2-sol-2026-11-17"), "gpt-6.2-sol");
        assert_eq!(family("claude-opus-5-5[1m]"), "claude-opus-5-5");
        // A model the list hasn't heard of is not priced as its neighbour.
        assert_eq!(prices.of("claude-opus-5-6"), None);
        assert_eq!(prices.of("claude-opus-50"), None);
        assert_eq!(prices.of("gpt-7-sol"), None);
        // A price from the building file wins over the built-in one.
        let mine = Prices::with(&[
            ("gpt-7-sol".into(), price(1.0, 8.0, 0.1)),
            ("claude-opus-5-5".into(), price(1.0, 1.0, 1.0)),
        ]);
        assert_eq!(mine.of("gpt-7-sol").map(|p| p.output), Some(8.0));
        assert_eq!(mine.of("claude-opus-5-5").map(|p| p.input), Some(1.0));
    }

    #[test]
    fn costs_follow_the_list_with_cache_fast_and_long_prompt_prices() {
        let prices = Prices::default();
        let million = Tokens {
            searches: 0,
            input: 1_000_000,
            output: 1_000_000,
            cache_write_5m: 1_000_000,
            cache_write_1h: 1_000_000,
            cache_read: 1_000_000,
        };
        // Opus 5.5: 4 in, 20 out, 5 and 8 for the two cache writes, 0.20 a read.
        let rate = prices.rate("claude-opus-5-5", false, 4_000_000);
        assert_eq!(rate, "claude-opus-5-5");
        assert!((prices.cost(&rate, &million).expect("priced") - 37.2).abs() < 1e-9);
        // Fast mode doubles all five.
        let rate = prices.rate("claude-opus-5-5", true, 0);
        assert_eq!(rate, "claude-opus-5-5+fast");
        assert!((prices.cost(&rate, &million).expect("priced") - 74.4).abs() < 1e-9);
        // Haiku 5.5 costs more past a 100K-token prompt: 0.50, 2.50, 0.625, 1, 0.05.
        assert_eq!(
            prices.rate("claude-haiku-5-5", false, 100_000),
            "claude-haiku-5-5"
        );
        let rate = prices.rate("claude-haiku-5-5", false, 100_001);
        assert_eq!(rate, "claude-haiku-5-5+long");
        assert!((prices.cost(&rate, &million).expect("priced") - 4.675).abs() < 1e-9);
        // Codex models have a long-context price too.
        let rate = prices.rate("gpt-6.2-astra", false, 300_000);
        let tokens = Tokens {
            input: 1_000_000,
            cache_read: 1_000_000,
            output: 1_000_000,
            ..Tokens::default()
        };
        assert!((prices.cost(&rate, &tokens).expect("priced") - 76.8).abs() < 1e-9);
        // No price: no cost, and never zero.
        assert_eq!(prices.cost("mystery", &million), None);
        // A model without a fast price doesn't get the standard one in fast mode.
        assert_eq!(prices.cost("claude-sonnet-5-5+fast", &million), None);
    }

    #[test]
    fn a_claude_session_counts_each_reply_once_and_its_agents_too() {
        let dir = root("claude");
        let main = dir.join("abc.jsonl");
        let agents = dir.join("abc/subagents");
        std::fs::create_dir_all(&agents).expect("mkdir");
        // One reply logged on two lines, then another reply.
        let text = [
            claude_line("m1", "2026-12-10T10:00:00Z", "claude-opus-5-5", 1_000_000),
            claude_line("m1", "2026-12-10T10:00:01Z", "claude-opus-5-5", 1_000_000),
            claude_line("m2", "2026-12-11T10:00:00Z", "claude-fable-5-2", 500_000),
        ]
        .concat();
        std::fs::write(&main, &text).expect("write");
        std::fs::write(
            agents.join("agent-x.jsonl"),
            claude_line("a1", "2026-12-11T11:00:00Z", "claude-haiku-5-5", 2_000_000),
        )
        .expect("write");
        let now = parse_rfc3339("2026-12-11T12:00:00Z").expect("time");
        let prices = Prices::default();
        let sessions = [session(Provider::Claude, main.clone(), now)];
        let mut ledger = Ledger::load(dir.join("spend.json"));
        assert!(ledger.update(&sessions, &prices, now));
        let accounts = ledger.accounts();
        assert_eq!(accounts.len(), 1);
        // 20 for the Opus reply, 20 for half a million Fable tokens, 1 for the agent.
        let (spent, unpriced) = cost(&accounts[0], &prices);
        assert!((spent - 41.0).abs() < 1e-9, "{spent}");
        assert_eq!(unpriced, 0);
        assert_eq!(accounts[0].meta.harness, "claude");
        assert_eq!(
            accounts[0].meta.title.as_deref(),
            Some("Fix the returns flow")
        );
        assert_eq!(accounts[0].meta.cwd.as_deref(), Some("/w/shop"));

        // Nothing new: nothing changes. A line appended: only it is read.
        assert!(!ledger.update(&sessions, &prices, now));
        std::fs::write(
            &main,
            format!(
                "{text}{}",
                claude_line("m3", "2026-12-11T11:30:00Z", "claude-opus-5-5", 1_000_000)
            ),
        )
        .expect("append");
        assert!(ledger.update(&sessions, &prices, now));
        assert!((cost(&ledger.accounts()[0], &prices).0 - 61.0).abs() < 1e-9);

        // Saved and loaded, the history is there, and so is how far it read.
        ledger.save();
        let mut again = Ledger::load(dir.join("spend.json"));
        assert!(!again.update(&sessions, &prices, now));
        assert!((cost(&again.accounts()[0], &prices).0 - 61.0).abs() < 1e-9);
        // A transcript moved to the Trash keeps what it spent.
        std::fs::remove_file(&main).expect("remove");
        again.update(&[], &prices, now);
        assert!((cost(&again.accounts()[0], &prices).0 - 61.0).abs() < 1e-9);
        // A new price list reprices the history without a transcript to read.
        let cheap = Prices::with(&[("claude-opus-5-5".into(), price(0.0, 1.0, 0.0))]);
        assert!((cost(&again.accounts()[0], &cheap).0 - 23.0).abs() < 1e-9);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_ledger_that_kept_fewer_days_gets_its_older_replies_back_once() {
        let dir = root("backfill");
        let main = dir.join("abc.jsonl");
        let agents = dir.join("abc/subagents");
        std::fs::create_dir_all(&agents).expect("mkdir");
        // An old reply and a recent one, and an agent's old reply.
        let text = [
            claude_line("old", "2026-09-01T10:00:00Z", "claude-opus-5-5", 1_000_000),
            claude_line("new", "2026-12-10T10:00:00Z", "claude-opus-5-5", 1_000_000),
        ]
        .concat();
        std::fs::write(&main, &text).expect("write");
        std::fs::write(
            agents.join("agent-x.jsonl"),
            claude_line(
                "a-old",
                "2026-09-02T10:00:00Z",
                "claude-haiku-5-5",
                2_000_000,
            ),
        )
        .expect("write");
        let now = parse_rfc3339("2026-12-11T12:00:00Z").expect("time");
        let prices = Prices::default();
        // Last written weeks ago, so its agents are no longer looked for.
        let sessions = [session(Provider::Claude, main.clone(), now - 30 * 86_400)];
        let path = dir.join("spend.json");
        let mut ledger = Ledger::load(path.clone());
        assert!(ledger.update(&sessions, &prices, now));
        assert!((cost(&ledger.accounts()[0], &prices).0 - 41.0).abs() < 1e-9);
        ledger.save();

        // What a ledger that kept 62 days would hold: the files read to the
        // end, September dropped, and no word of having read a full year.
        let mut saved: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("json");
        for tail in saved["tails"].as_object_mut().expect("tails").values_mut() {
            let tail = tail.as_object_mut().expect("tail");
            tail.remove("backfilled");
            let days = tail["days"].as_object_mut().expect("days");
            days.retain(|day, _| day.as_str() >= "2026-10-10");
        }
        let seen = saved["seen"].as_object_mut().expect("seen");
        seen.retain(|day, _| day.as_str() >= "2026-10-10");
        std::fs::write(&path, saved.to_string()).expect("write");

        let mut old = Ledger::load(path.clone());
        assert!((cost(&old.accounts()[0], &prices).0 - 20.0).abs() < 1e-9);
        // The first pass brings September back, the agent's too, and counts
        // the recent reply no second time.
        assert!(old.update(&sessions, &prices, now));
        assert!((cost(&old.accounts()[0], &prices).0 - 41.0).abs() < 1e-9);
        assert!(!old.update(&sessions, &prices, now));
        // Saved, it is not done again.
        old.save();
        let mut again = Ledger::load(path);
        assert!(!again.update(&sessions, &prices, now));
        assert!((cost(&again.accounts()[0], &prices).0 - 41.0).abs() < 1e-9);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn explicit_usage_tiers_and_search_fees() {
        let mut rate = price(1., 2., 0.1);
        rate.fast = Some((2., 4.));
        rate.search_usd = Some(0.02);
        let prices = Prices::with(&[("demo".into(), rate)]);
        let mut tail = Tail::default();
        tail.codex_line(
            r#"{"type":"turn_context","payload":{"model":"demo","service_tier":"priority"}}"#,
            &prices,
        );
        tail.codex_line(r#"{"timestamp":"2026-12-11T12:00:00Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"output_tokens":1000000}}}}"#,&prices);
        tail.cursor_line(r#"{"timestamp":"2026-12-11T12:00:00Z","role":"assistant","model":"demo","usage":{"input_tokens":1000000}}"#,&prices);
        let rates = tail.days.values().next().expect("day");
        assert_eq!(prices.cost("demo+fast", &rates["demo+fast"]), Some(4.));
        assert_eq!(prices.cost("demo", &rates["demo"]), Some(1.));
        let mut tokens = rates["demo"];
        tokens.searches = 2;
        assert_eq!(prices.cost("demo", &tokens), Some(1.04));
    }

    #[test]
    fn copied_reply_keeps_its_original_owner_even_if_the_original_was_modified_later() {
        let dir = root("explicit-origin");
        let now = parse_rfc3339("2026-12-11T12:00:00Z").expect("time");
        let mut original = session(Provider::Claude, dir.join("original.jsonl"), now);
        original.id = "original".into();
        let mut fork = session(Provider::Claude, dir.join("fork.jsonl"), now - 1);
        fork.id = "fork".into();
        let line = claude_line("m1", "2026-12-10T10:00:00Z", "demo", 100).replacen(
            '{',
            r#"{"sessionId":"original","#,
            1,
        );
        for path in [&original.path, &fork.path] {
            std::fs::write(path, &line).expect("fixture");
        }
        let mut ledger = Ledger::default();
        ledger.update(&[fork, original.clone()], &Prices::default(), now);
        let accounts = ledger.accounts();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].path, original.path);
        std::fs::remove_dir_all(dir).expect("cleanup");
    }

    #[test]
    fn a_resumed_session_does_not_bill_the_replies_it_copied() {
        let dir = root("resume");
        let first = dir.join("first.jsonl");
        let resumed = dir.join("resumed.jsonl");
        let old = claude_line("m1", "2026-12-10T10:00:00Z", "claude-opus-5-5", 1_000_000);
        std::fs::write(&first, &old).expect("write");
        // The resumed transcript starts with a copy of the first one's reply.
        std::fs::write(
            &resumed,
            format!(
                "{old}{}",
                claude_line("m2", "2026-12-11T09:00:00Z", "claude-opus-5-5", 500_000)
            ),
        )
        .expect("write");
        let now = parse_rfc3339("2026-12-11T12:00:00Z").expect("time");
        let prices = Prices::default();
        // Listed newest first, as the catalog does.
        let sessions = [
            session(Provider::Claude, resumed.clone(), now),
            session(Provider::Claude, first.clone(), now - 86_400),
        ];
        let mut ledger = Ledger::default();
        ledger.update(&sessions, &prices, now);
        let accounts = ledger.accounts();
        let of = |path: &Path| {
            accounts
                .iter()
                .find(|account| account.path == path)
                .map(|account| cost(account, &prices).0)
        };
        assert_eq!(of(&first), Some(20.0));
        assert_eq!(of(&resumed), Some(10.0));
        // Saved and loaded, the copy is still known to be one.
        ledger.path = Some(dir.join("spend.json"));
        ledger.save();
        let mut again = Ledger::load(dir.join("spend.json"));
        let third = dir.join("third.jsonl");
        std::fs::write(&third, &old).expect("write");
        let mut sessions = sessions.to_vec();
        sessions.push(session(Provider::Claude, third.clone(), now));
        again.update(&sessions, &prices, now);
        assert!(
            again.accounts().iter().all(|account| account.path != third),
            "a transcript of copies alone spent nothing"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn codex_adds_what_its_running_total_grew_by_and_says_what_has_no_price() {
        let dir = root("codex");
        let file = dir.join("rollout.jsonl");
        let count = |at: &str, input: u64, cached: u64, output: u64| {
            format!(
                "{{\"timestamp\":\"{at}\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"info\":{{\"total_token_usage\":{{\"input_tokens\":{input},\"cached_input_tokens\":{cached},\"output_tokens\":{output}}},\"last_token_usage\":{{\"input_tokens\":1000}}}}}}}}\n"
            )
        };
        let model = |name: &str| {
            format!("{{\"type\":\"turn_context\",\"payload\":{{\"model\":\"{name}\"}}}}\n")
        };
        let text = [
            model("gpt-6.1-sol"),
            count("2026-12-10T01:00:00Z", 1_000_000, 0, 100_000),
            // The same count again, as Codex writes when only its limits moved.
            count("2026-12-10T01:00:01Z", 1_000_000, 0, 100_000),
            count("2026-12-10T02:00:00Z", 3_000_000, 1_000_000, 200_000),
            model("gpt-9-nova"),
            count("2026-12-10T03:00:00Z", 3_500_000, 1_000_000, 200_000),
        ]
        .concat();
        std::fs::write(&file, text).expect("write");
        let now = parse_rfc3339("2026-12-10T12:00:00Z").expect("time");
        let prices = Prices::default();
        let mut ledger = Ledger::default();
        ledger.update(&[session(Provider::Codex, file, now)], &prices, now);
        let (spent, unpriced) = cost(&ledger.accounts()[0], &prices);
        // Priced: 2M fresh input at $2, 1M cached at $0.10, 0.2M output at $10.
        assert!((spent - (4.0 + 0.1 + 2.0)).abs() < 1e-9, "{spent}");
        // The model without a price is counted in tokens and said to be unpriced.
        assert_eq!(unpriced, 500_000);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_step_the_api_ran_on_its_own_is_billed_with_the_reply() {
        let line = r#"{"type":"assistant","timestamp":"2026-12-10T10:00:00Z","requestId":"r","message":{"id":"m","model":"claude-opus-5-5","usage":{"input_tokens":10,"output_tokens":5,"cache_creation_input_tokens":7,"cache_creation":{"ephemeral_1h_input_tokens":7,"ephemeral_5m_input_tokens":0},"speed":"fast","iterations":[{"type":"compaction","input_tokens":100,"output_tokens":20},{"type":"message","input_tokens":10,"output_tokens":5}]}}}"#;
        let value: Value = serde_json::from_str(line).expect("json");
        let (id, _, call) = claude_call(&value).expect("a call");
        assert_eq!(id, "m:r");
        assert_eq!(
            call.tokens,
            Tokens {
                input: 110,
                output: 25,
                cache_write_1h: 7,
                ..Tokens::default()
            }
        );
        assert!(call.fast);
        assert_eq!(call.prompt, 17);
        // A reply the harness wrote itself bills nothing.
        let synthetic = r#"{"type":"assistant","timestamp":"2026-12-10T10:00:00Z","message":{"id":"x","model":"<synthetic>","usage":{"input_tokens":0,"output_tokens":0}}}"#;
        assert!(claude_call(&serde_json::from_str(synthetic).expect("json")).is_none());
    }

    #[test]
    fn a_worktree_counts_under_the_repository_it_came_from() {
        let dir = root("project");
        let repo = dir.join("herdr");
        std::fs::create_dir_all(repo.join(".git/worktrees/floors")).expect("mkdir");
        std::fs::create_dir_all(repo.join("plugins/argus")).expect("mkdir");
        let worktree = dir.join("herdr-worktrees/floors");
        std::fs::create_dir_all(worktree.join("src")).expect("mkdir");
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}/.git/worktrees/floors\n", repo.display()),
        )
        .expect("write");
        assert_eq!(project_of(&repo.join("plugins/argus")), repo);
        assert_eq!(project_of(&worktree.join("src")), repo);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn money_and_tokens_read_short() {
        assert_eq!(money(0.416), "$0.42");
        assert_eq!(money(41.2), "$41.20");
        assert_eq!(money(1204.1), "$1,204.10");
        assert_eq!(money(1_234_567.0), "$1,234,567.00");
        assert_eq!(format_tokens(950), "950");
        assert_eq!(format_tokens(12_400), "12k");
        assert_eq!(format_tokens(1_240_000), "1.2M");
    }
}
