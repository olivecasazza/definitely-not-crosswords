//! Family-friendly content filter for generated crosswords: answers, clue
//! glosses and requested topics.
//!
//! Deliberately simple: an answer blocklist plus WordNet usage labels.
//! WordNet marks crude senses in the gloss itself ("obscene terms for ...",
//! "offensive term for ...", "(vulgar)"), so dropping those senses removes the
//! adult clue while keeping a clean sense of the same word.

use regex::Regex;
use std::sync::LazyLock;

/// Answers never placed in a grid, whatever their clue.
const BLOCKED_WORDS: &[&str] = &[
    "ANAL",
    "ANUS",
    "ARSE",
    "ASS",
    "BASTARD",
    "BDSM",
    "BITCH",
    "BOLLOCKS",
    "BONER",
    "BOOB",
    "BOOBS",
    "BUGGER",
    "BUTTHOLE",
    "CLIT",
    "CLITORIS",
    "COCK",
    "COCAINE",
    "CRACKHEAD",
    "CUM",
    "CUNT",
    "DAMN",
    "DICK",
    "DILDO",
    "DYKE",
    "EJACULATE",
    "EROTIC",
    "EROTICA",
    "FAG",
    "FAGGOT",
    "FELLATIO",
    "FUCK",
    "GENITAL",
    "GENITALS",
    "HEROIN",
    "HOOKER",
    "HORNY",
    "INCEST",
    "JIZZ",
    "KIKE",
    "MASTURBATE",
    "METH",
    "MOLEST",
    "NAZI",
    "NIGGER",
    "NUDE",
    "NYMPHO",
    "ORGASM",
    "ORGY",
    "PEDOPHILE",
    "PENIS",
    "PIMP",
    "PISS",
    "PORN",
    "PORNO",
    "PROSTITUTE",
    "PUBIC",
    "PUSSY",
    "RAPE",
    "RAPIST",
    "SCROTUM",
    "SEMEN",
    "SEX",
    "SEXY",
    "SHIT",
    "SLUT",
    "SODOMY",
    "SPERM",
    "SPIC",
    "STRIPPER",
    "TESTICLE",
    "TITS",
    "TITTY",
    "TWAT",
    "VAGINA",
    "VIAGRA",
    "VULVA",
    "WANK",
    "WHORE",
];

/// WordNet usage labels and senses that make a clue unsuitable.
static BLOCKED_GLOSS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)\b(
            vulgar | obscene | profan\w* | derogatory | disparaging | slur
          | offensive\s+(term|name|word|slang) | ethnic\s+(slur|term)
          | sexual\w* | sex\s+act | copulat\w* | intercourse | genital\w* | erotic\w*
          | pornograph\w* | prostitut\w* | masturbat\w* | orgasm\w* | fornicat\w*
          | narcotic | illegal\s+drug | hallucinogen\w*
        )\b",
    )
    .expect("valid regex")
});

/// Words in a requested topic that ask for adult or hateful material.
static BLOCKED_TOPIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)\b(
            sex\w* | porn\w* | xxx | nsfw | nud(e|es|ity) | naked | erotic\w* | fetish\w*
          | kink\w* | adult | obscen\w* | vulgar | profanit\w* | swear\s*words? | curse\s*words?
          | slurs? | drugs? | gore | gory
        )\b",
    )
    .expect("valid regex")
});

/// True when `word` must never be an answer.
pub fn blocked_word(word: &str) -> bool {
    let w = word.trim().to_ascii_uppercase();
    BLOCKED_WORDS.contains(&w.as_str())
}

/// True when a definition is a crude, offensive or sexual sense.
pub fn blocked_gloss(gloss: &str) -> bool {
    BLOCKED_GLOSS.is_match(gloss)
}

/// True when a requested topic asks for adult or hateful material.
pub fn adult_topic(topic: &str) -> bool {
    BLOCKED_TOPIC.is_match(topic)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_answers_are_rejected_case_insensitively() {
        assert!(blocked_word("fuck"));
        assert!(blocked_word(" PORN "));
        assert!(!blocked_word("LIGHTHOUSE"));
        // Only whole answers: words that merely contain a blocked one stay.
        assert!(!blocked_word("ASSESS"));
        assert!(!blocked_word("SUSSEX"));
    }

    #[test]
    fn crude_senses_are_rejected_clean_ones_kept() {
        assert!(blocked_gloss("obscene terms for female genitals"));
        assert!(blocked_gloss("offensive term for a homosexual man"));
        assert!(blocked_gloss("a narcotic that is considered a hard drug"));
        // WordNet's rooster sense of COCK and the military sense of OFFENSIVE.
        assert!(!blocked_gloss("adult male chicken"));
        assert!(!blocked_gloss("the action of attacking an enemy"));
        assert!(!blocked_gloss("an offensive against an enemy"));
    }

    #[test]
    fn adult_topics_are_refused_others_allowed() {
        assert!(adult_topic("Sexy Movie Stars"));
        assert!(adult_topic("NSFW jokes"));
        assert!(adult_topic("drugs and parties"));
        assert!(!adult_topic("Lighthouses and the Sea"));
        assert!(!adult_topic("Football Offensive Plays"));
        assert!(!adult_topic("Sussex villages"));
        assert!(!adult_topic("Ancient Egypt"));
    }
}
