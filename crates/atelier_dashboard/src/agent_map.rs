//! The agent sessions as data: what each card says and the order they come in.

use agent_ui::ThreadId;
use chrono::{DateTime, Utc};
use gpui::SharedString;
use ui::IconName;

/// In the order the cards are sorted: what needs the user comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Waiting,
    Failed,
    Working,
    Done,
    /// Saved, but not loaded: opening it brings it back.
    Closed,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::Waiting => "waiting for you",
            State::Failed => "failed",
            State::Working => "working",
            State::Done => "done",
            State::Closed => "closed",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Card {
    pub thread_id: ThreadId,
    pub agent: SharedString,
    pub icon: IconName,
    /// The agent's own logo, when it ships one.
    pub logo: Option<SharedString>,
    pub title: SharedString,
    pub state: State,
    /// The command, file or answer the session is at.
    pub activity: Option<SharedString>,
    pub at: Option<DateTime<Utc>>,
    pub added: u32,
    pub removed: u32,
}

pub fn sort(cards: &mut [Card]) {
    cards.sort_by(|left, right| {
        left.state
            .cmp(&right.state)
            .then_with(|| right.at.cmp(&left.at))
    });
}

/// `1 waiting for you · 2 working`, without the states nobody is in.
pub fn summary<'a>(cards: impl Iterator<Item = &'a Card>) -> String {
    let states: Vec<State> = cards.map(|card| card.state).collect();
    [State::Waiting, State::Failed, State::Working]
        .into_iter()
        .filter_map(|state| {
            let count = states.iter().filter(|other| **other == state).count();
            (count > 0).then(|| format!("{count} {}", state.label()))
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

pub fn age(at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let minutes = (now - at).num_minutes().max(0);
    match minutes {
        0 => "now".to_string(),
        1..60 => format!("{minutes} min"),
        60..1440 => format!("{} h", minutes / 60),
        _ => format!("{} d", minutes / 1440),
    }
}

/// The first line of `markdown` that says something, without its marks.
pub fn first_line(markdown: &str) -> Option<SharedString> {
    markdown
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("```"))
        .map(|line| {
            line.trim_start_matches(['#', '>', '-', '*', ' '])
                .replace(['`', '*'], "")
        })
        .find(|line| !line.is_empty())
        .map(SharedString::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;

    fn card(title: &'static str, state: State, minutes_ago: i64) -> Card {
        Card {
            thread_id: ThreadId::new(),
            agent: "Claude".into(),
            icon: IconName::Terminal,
            logo: None,
            title: title.into(),
            state,
            activity: None,
            at: DateTime::from_timestamp(1_000_000, 0)
                .map(|now| now - TimeDelta::minutes(minutes_ago)),
            added: 0,
            removed: 0,
        }
    }

    #[test]
    fn what_needs_the_user_comes_first_then_the_most_recent() {
        let mut cards = [
            card("closed", State::Closed, 0),
            card("old work", State::Working, 9),
            card("new work", State::Working, 1),
            card("question", State::Waiting, 60),
        ];
        sort(&mut cards);
        let titles: Vec<&str> = cards.iter().map(|card| card.title.as_ref()).collect();
        assert_eq!(titles, ["question", "new work", "old work", "closed"]);
    }

    #[test]
    fn sums_up_only_the_sessions_that_are_busy() {
        let cards = [
            card("a", State::Working, 0),
            card("b", State::Working, 0),
            card("c", State::Waiting, 0),
            card("d", State::Closed, 0),
        ];
        assert_eq!(summary(cards.iter()), "1 waiting for you · 2 working");
        assert_eq!(summary(cards[3..].iter()), "");
    }

    #[test]
    fn says_how_long_ago() {
        let now = Utc::now();
        let ago = |minutes| age(now - TimeDelta::minutes(minutes), now);
        assert_eq!(ago(0), "now");
        assert_eq!(ago(59), "59 min");
        assert_eq!(ago(61), "1 h");
        assert_eq!(ago(3000), "2 d");
    }

    #[test]
    fn reads_the_first_line_that_says_something() {
        assert_eq!(
            first_line("```sh\ncargo test\n```").as_deref(),
            Some("cargo test")
        );
        assert_eq!(
            first_line("\n## The `map` is **ready**").as_deref(),
            Some("The map is ready")
        );
        assert_eq!(first_line("\n"), None);
    }
}
