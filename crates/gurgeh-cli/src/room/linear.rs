//! Anti-corruption layer between Linear's and Infinitary's words (sub-issue,
//! "I'll take it") and the room's entry vocabulary. Nothing outside this file
//! decides how a Linear reference or a reaction is spelled in an entry.

use std::sync::OnceLock;

use regex::Regex;

use crate::link::acl::board_item;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reaction {
    Like,
    Concern,
    Question,
    Take,
}

impl Reaction {
    pub fn parse(word: &str) -> Option<Self> {
        let folded: String = word
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect();
        match folded.as_str() {
            "like" => Some(Self::Like),
            "concern" => Some(Self::Concern),
            "question" => Some(Self::Question),
            "take" | "illtakeit" => Some(Self::Take),
            _ => None,
        }
    }

    pub fn wire(self) -> &'static str {
        match self {
            Self::Like => "like",
            Self::Concern => "concern",
            Self::Question => "question",
            Self::Take => "take",
        }
    }
}

fn key_pattern() -> &'static Regex {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    PATTERN.get_or_init(|| {
        #[allow(clippy::expect_used, reason = "constant pattern, compiled once")]
        Regex::new(r"^[A-Za-z][A-Za-z0-9]*-[0-9]+$").expect("issue key pattern is valid")
    })
}

/// A Linear sub-issue as the entries spell it: its issue URL, or its upper-cased key.
pub fn sub_issue(input: &str) -> Result<String, String> {
    let input = input.trim();
    if let Some(url) = board_item(input) {
        if url.contains("linear.app/") {
            return Ok(url);
        }
    }
    if key_pattern().is_match(input) {
        return Ok(input.to_uppercase());
    }
    Err("a part is named by its Linear sub-issue: an issue link or a key such as EXA-12".into())
}

/// The same sub-issue however it was written: URL and key meet at the key.
pub fn issue_key(reference: &str) -> String {
    reference
        .rsplit('/')
        .next()
        .unwrap_or(reference)
        .to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_four_pings_are_recognised_however_a_person_spells_them() {
        assert_eq!(Reaction::parse("Like"), Some(Reaction::Like));
        assert_eq!(Reaction::parse("concern"), Some(Reaction::Concern));
        assert_eq!(Reaction::parse("QUESTION"), Some(Reaction::Question));
        assert_eq!(Reaction::parse("I'll take it"), Some(Reaction::Take));
        assert_eq!(Reaction::parse("shrug"), None);
    }

    #[test]
    fn a_sub_issue_is_a_linear_link_or_a_key() {
        assert_eq!(
            sub_issue("https://linear.app/demo/issue/EXA-12/some-slug").unwrap(),
            "https://linear.app/demo/issue/EXA-12"
        );
        assert_eq!(sub_issue("exa-12").unwrap(), "EXA-12");
        assert!(sub_issue("https://trello.com/c/abcd1234").is_err());
        assert!(sub_issue("make it faster").is_err());
    }

    #[test]
    fn a_link_and_its_key_name_the_same_part() {
        assert_eq!(
            issue_key("https://linear.app/demo/issue/EXA-12"),
            issue_key("exa-12")
        );
    }
}
