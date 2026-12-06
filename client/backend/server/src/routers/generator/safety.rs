//! Content safety filters for generated crossword words, clues, and topics.

const BLOCKED_WORDS: &[&str] = &[
    "ANAL", "ANUS", "ASS", "BDSM", "BITCH", "COCK", "CUNT", "DICK", "FAG",
    "FUCK", "HITLER", "JIZZ", "KILL", "NAZI", "NIGGER", "PENIS", "PORN", "PUSSY",
    "RAPE", "SHIT", "SLUT", "SPERM", "TITS", "VAGINA", "WHORE", "XANAX", "HEROIN",
    "COCAINE", "METH", "OPIUM",
];

const BLOCKED_GLOSS_PATTERNS: &[&str] = &[
    "vulgar", "obscene", "offensive", "derogatory", "slur", "sexual", "profan",
    "sex act", "sexually", "explicit", "insulting",
];

/// Returns true when a dictionary answer is unsuitable for a family-friendly puzzle.
pub fn blocked_word(word: &str) -> bool {
    let normalized = word.trim().to_ascii_uppercase();
    BLOCKED_WORDS.iter().any(|blocked| *blocked == normalized)
}

/// Returns true when a definition contains a safety-sensitive sense.
pub fn blocked_gloss(gloss: &str) -> bool {
    let normalized = gloss.to_ascii_lowercase();
    BLOCKED_GLOSS_PATTERNS
        .iter()
        .any(|pattern| normalized.contains(pattern))
}

/// Refuse topics which explicitly request adult or hateful material.
pub fn adult_topic(topic: &str) -> bool {
    let normalized = topic.to_ascii_lowercase();
    BLOCKED_GLOSS_PATTERNS.iter().any(|p| normalized.contains(p))
        || ["porn", "sex", "xxx", "nsfw", "nude", "nudity", "erotic", "drugs", "gore", "slurs"]
            .iter()
            .any(|p| normalized.split_whitespace().any(|word| word == *p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_word_is_rejected() { assert!(blocked_word("FUCK")); }
    #[test]
    fn offensive_sense_is_rejected() { assert!(blocked_gloss("An offensive insult")); }
    #[test]
    fn clean_word_is_kept() { assert!(!blocked_word("LIGHTHOUSE")); }
    #[test]
    fn adult_topic_is_rejected() { assert!(adult_topic("adult sexual themes")); }
}
