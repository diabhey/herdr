//! `argus summary`: the board's agent numbers as text, for a standup or a script.

use super::journal::Journal;
use super::{build_lanes, host, model};
use std::collections::HashSet;

/// Text report over every session in the journal. Live agents belong to
/// `session`, the server the herdr CLI reaches from here.
pub fn print(
    journal: Option<&Journal>,
    session: String,
    hours: i64,
    now: i64,
) -> anyhow::Result<()> {
    let Some(journal) = journal else {
        anyhow::bail!(
            "no journal: HERDR_PLUGIN_STATE_DIR is unset. Run from the argus plugin or pass --journal PATH"
        );
    };
    let from = now - hours * 3600;
    let transitions = journal.load();
    let agents = host::agents(None).ok();
    let labels = host::labels(None).unwrap_or_default();
    let observed = agents
        .iter()
        .flatten()
        .map(|agent| {
            (
                agent.target.pane_id.clone(),
                model::Observed {
                    status: agent.status,
                    since: now,
                    first_seen: true,
                },
            )
        })
        .collect();
    let lanes = build_lanes(
        &transitions,
        agents.as_deref(),
        &session,
        &observed,
        &labels,
        now,
        from,
    );
    let mut total = model::LaneStats::default();
    let mut rows = Vec::new();
    for lane in &lanes {
        let stats = model::lane_stats(&lane.segments, from, now);
        total.busy += stats.busy;
        total.waited += stats.waited;
        total.handoffs += stats.handoffs;
        if stats.longest_wait > total.longest_wait {
            total.longest_wait = stats.longest_wait;
        }
        if stats.busy > 0 || stats.waited > 0 || lane.live.is_some() {
            rows.push((lane, stats));
        }
    }
    rows.sort_by_key(|(_, stats)| -(stats.busy + stats.waited));
    println!(
        "argus · last {} · {} agents",
        model::format_short(hours * 3600),
        rows.len()
    );
    println!(
        "  worked        {:>8}   {:.1} agents at once on average",
        model::format_duration(total.busy),
        total.busy as f64 / (hours * 3600) as f64
    );
    println!(
        "  waited on you {:>8}   over {} handoffs, longest {}",
        model::format_duration(total.waited),
        total.handoffs,
        model::format_duration(total.longest_wait)
    );
    if !rows.is_empty() {
        println!();
    }
    let sessions: HashSet<&str> = rows.iter().map(|(lane, _)| lane.session.as_str()).collect();
    let placed: Vec<_> = rows
        .into_iter()
        .map(|(lane, stats)| {
            // With one session the column is noise; with several it is the
            // only way to tell two `w1:p1` agents apart.
            let place = if sessions.len() > 1 {
                format!("{}:{}", host::session_label(&lane.session), lane.place)
            } else {
                lane.place.clone()
            };
            (lane, stats, place)
        })
        .collect();
    let name_width = placed
        .iter()
        .map(|(lane, ..)| lane.name.chars().count())
        .max()
        .unwrap_or(0);
    let place_width = placed
        .iter()
        .map(|(.., place)| place.chars().count())
        .max()
        .unwrap_or(0);
    for (lane, stats, place) in placed {
        let state = lane.live.map_or("closed", model::Status::label);
        println!(
            "  {:<name_width$}  {:<place_width$}  {:<8} worked {:>7}  waited {:>7}  ({} handoff{})",
            lane.name,
            place,
            state,
            model::format_duration(stats.busy),
            model::format_duration(stats.waited),
            stats.handoffs,
            if stats.handoffs == 1 { "" } else { "s" }
        );
    }
    if transitions.is_empty() {
        println!("\n  journal {} is empty so far", journal.path().display());
    }
    Ok(())
}
