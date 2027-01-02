//! Answer-leak detection: a generated clue must never reveal its answer.
//!
//! WordNet glosses often contain the word they define ("fire: to set fire to"),
//! so clue candidates are filtered here before they can be chosen, and the
//! final result is asserted again before it is returned or persisted. The check
//! is deliberately conservative — over-rejecting a clue only moves the word to
//! another definition — while still refusing the obvious leaks:
//!
//! * case and punctuation are ignored ("Fire!" == "fire");
//! * whole-token matches ("fire" inside "to set fire");
//! * regular inflections and derivations of the answer (plural, -ed, -ing,
//!   -er/-est, -ly, doubled consonants, dropped e, y -> ies/ied/ily);
//! * answers of 4+ letters embedded inside a token, or spanning a hyphen or a
//!   space (FIREMAN vs "fire man" / "fire-man");
//! * but NOT short answers inside unrelated words (ART vs "part"), where a
//!   substring rule would drown the dictionary in false positives.

/// True when `clue` reveals `answer`. `answer` is the grid word (upper case),
/// `clue` the candidate or final clue text.
pub fn clue_reveals_answer(answer: &str, clue: &str) -> bool {
    let answer = normalize(answer);
    if answer.is_empty() {
        return false;
    }
    let tokens = tokenize(clue);
    let forms = inflections(&answer);
    let embeddable = answer.chars().count() >= 4;

    for t in &tokens {
        // Whole token: the answer itself or a regular inflection/derivation.
        if forms.iter().any(|f| f == t) {
            return true;
        }
        // The answer is an inflection of the clue's word ("cat" for CATS), or
        // the clue spends one of the answer's parts ("york" for NEWYORK).
        if t.len() >= 3 && inflections(t).contains(&answer) {
            return true;
        }
        if t.len() >= 4 && answer.contains(t.as_str()) && !STOP_WORDS.contains(&t.as_str()) {
            return true;
        }
        // Longer answers embedded inside a token ("fire" in "firefly").
        if embeddable && t.contains(answer.as_str()) {
            return true;
        }
    }
    // The answer spanning a hyphen or a space: adjacent tokens concatenated
    // ("fire man" and "fire-man" both tokenize to [fire, man]).
    for pair in tokens.windows(2) {
        let joined = format!("{}{}", pair[0], pair[1]);
        if joined == answer || (embeddable && joined.contains(answer.as_str())) {
            return true;
        }
    }
    // The answer spelled out in pieces, with or without a joining word
    // ("K, REE and P" for KREEP).
    let pieces: Vec<&str> = tokens
        .iter()
        .map(String::as_str)
        .filter(|t| !matches!(*t, "and" | "or"))
        .collect();
    (0..pieces.len()).any(|start| spells(&pieces[start..], &answer))
}

/// True when the first two or more `pieces`, run together, are exactly `answer`.
fn spells(pieces: &[&str], answer: &str) -> bool {
    let mut rest = answer;
    for (i, piece) in pieces.iter().enumerate() {
        match rest.strip_prefix(piece) {
            Some("") => return i > 0,
            Some(r) => rest = r,
            None => return false,
        }
    }
    false
}

/// Clue words common enough that finding one inside an answer says nothing.
const STOP_WORDS: &[&str] = &[
    "that", "this", "with", "from", "have", "into", "over", "some", "when", "what", "your",
    "their", "them", "than", "then", "also", "very", "more", "most", "such",
];

/// Lower-case alphanumeric only; anything else (spaces, hyphens, punctuation,
/// non-ASCII) is dropped so "Fire-man!" and "fireman" compare equal.
fn normalize(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Split into lower-cased alphanumeric tokens on any non-alphanumeric
/// character (so hyphens and spaces both separate tokens).
fn tokenize(text: &str) -> Vec<String> {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

/// The word plus its regular inflections and derivations: plural / 3rd person,
/// past tense, present participle, comparative / superlative, adverb. Over-
/// generating is safe (a generated non-word simply never matches a real clue
/// token); missing a regular form would let a leak through, so the rules lean
/// inclusive. Irregular forms (ran, went, feet) are not generated — the
/// substring rule for 4+ letter answers covers most of those in practice.
fn inflections(word: &str) -> Vec<String> {
    let b = word.as_bytes();
    let n = b.len();
    let mut out = vec![word.to_string()];
    if n == 0 {
        return out;
    }
    let is_vowel = |i: usize| matches!(b[i], b'a' | b'e' | b'i' | b'o' | b'u');
    let ends_y_cons = n >= 2 && b[n - 1] == b'y' && !is_vowel(n - 2);
    let ends_e = b[n - 1] == b'e';
    // Consonant-vowel-consonant: double the final consonant (run -> running,
    // big -> bigger). w/x/y never double; a final y after a consonant was
    // handled by ends_y_cons above.
    let cvc = n >= 3
        && !is_vowel(n - 3)
        && is_vowel(n - 2)
        && !is_vowel(n - 1)
        && !matches!(b[n - 1], b'w' | b'x' | b'y');
    let last = b[n - 1] as char;
    let stem = &word[..n - 1]; // for dropped-e forms

    // plural / 3rd-person singular
    if ends_y_cons {
        out.push(format!("{}ies", stem));
    } else if matches!(last, 's' | 'x' | 'z') || word.ends_with("ch") || word.ends_with("sh") {
        out.push(format!("{}es", word));
    } else {
        out.push(format!("{}s", word));
    }
    // past tense / past participle
    if ends_y_cons {
        out.push(format!("{}ied", stem));
    } else if ends_e {
        out.push(format!("{}d", word));
    } else if cvc {
        out.push(format!("{}{}ed", word, last));
    } else {
        out.push(format!("{}ed", word));
    }
    // present participle / gerund
    if ends_e && !word.ends_with("ee") {
        out.push(format!("{}ing", stem));
    } else if cvc {
        out.push(format!("{}{}ing", word, last));
    } else {
        out.push(format!("{}ing", word));
    }
    // comparative / superlative
    if ends_y_cons {
        out.push(format!("{}ier", stem));
        out.push(format!("{}iest", stem));
    }
    if ends_e {
        out.push(format!("{}er", stem));
        out.push(format!("{}est", stem));
    } else if cvc {
        out.push(format!("{}{}er", word, last));
        out.push(format!("{}{}est", word, last));
    } else {
        out.push(format!("{}er", word));
        out.push(format!("{}est", word));
    }
    // adverb
    if ends_y_cons {
        out.push(format!("{}ily", stem));
    } else {
        out.push(format!("{}ly", word));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_token_is_case_and_punctuation_insensitive() {
        assert!(clue_reveals_answer("FIRE", "to set fire"));
        assert!(clue_reveals_answer("FIRE", "Fire!"));
        assert!(clue_reveals_answer("FIRE", "'fire.'"));
        assert!(clue_reveals_answer("FIRE", "fire"));
        assert!(!clue_reveals_answer("FIRE", "to set ablaze"));
    }

    #[test]
    fn inflections_and_derivations_match() {
        // plural, incl. y -> ies
        assert!(clue_reveals_answer("CAT", "cats and dogs"));
        assert!(clue_reveals_answer("FLY", "flies of the night"));
        assert!(clue_reveals_answer("BOX", "boxes"));
        // past tense: dropped e, doubled consonant, plain +ed
        assert!(clue_reveals_answer("DIE", "he died yesterday"));
        assert!(clue_reveals_answer("DOG", "dogged pursuit"));
        assert!(clue_reveals_answer("JUMP", "jumped the fence"));
        // present participle: doubled consonant
        assert!(clue_reveals_answer("RUN", "sprinting, running"));
        // -er / -est with doubling
        assert!(clue_reveals_answer("BIG", "bigger and better"));
        // -ing with dropped e
        assert!(clue_reveals_answer("MAKE", "making"));
        // -ly
        assert!(clue_reveals_answer("QUICK", "quickly done"));
        assert!(clue_reveals_answer("HAPPY", "happily ever after"));
    }

    #[test]
    fn long_answers_embedded_in_a_token_or_across_a_boundary() {
        assert!(clue_reveals_answer("FIRE", "firefly"));
        assert!(clue_reveals_answer("STAR", "starlight"));
        assert!(clue_reveals_answer("FIREMAN", "fire man"));
        assert!(clue_reveals_answer("FIREMAN", "fire-man"));
        assert!(clue_reveals_answer("FIREMAN", "the fireman"));
        assert!(clue_reveals_answer("FIREMAN", "a fire man and his tools"));
        // half of a run-together answer gives it away
        assert!(clue_reveals_answer("FIREMAN", "fire"));
    }

    #[test]
    fn short_answers_do_not_match_inside_unrelated_words() {
        // The spec example: ART must not flag "part".
        assert!(!clue_reveals_answer("ART", "part"));
        assert!(!clue_reveals_answer("ART", "part time job"));
        assert!(!clue_reveals_answer("CAT", "concatenate"));
        assert!(!clue_reveals_answer("DOG", "dogma"));
        // ...but a short answer as a whole token is still caught.
        assert!(clue_reveals_answer("ART", "a work of art"));
        assert!(clue_reveals_answer("CAT", "cats"));
    }

    #[test]
    fn parts_and_base_forms_of_the_answer_leak() {
        for (answer, clue) in [
            ("CATS", "Cat ___"),
            ("FIRED", "Gave the fire order"),
            ("HAPPY", "Happier than before"),
            ("ICECREAM", "Cream in a cone"),
            ("NEWYORK", "York's newer namesake"),
        ] {
            assert!(clue_reveals_answer(answer, clue), "{answer}: {clue}");
        }
        assert!(!clue_reveals_answer("THATCH", "Roof that sheds rain"));
    }

    #[test]
    fn answers_spelled_out_in_pieces_leak() {
        for (answer, clue) in [
            ("KREEP", "Lunar-rock shorthand for K, REE and P"),
            ("NASA", "N.A.S.A., for short"),
            ("HAL", "H-A-L"),
        ] {
            assert!(clue_reveals_answer(answer, clue), "{answer}: {clue}");
        }
        assert!(!clue_reveals_answer("KREEP", "Moon rock rich in K and P"));
        assert!(!clue_reveals_answer(
            "HAL",
            "Red-eyed 9000 in a Kubrick film"
        ));
    }

    #[test]
    fn empty_answer_never_reveals() {
        assert!(!clue_reveals_answer("", "anything at all"));
    }

    #[test]
    fn inflection_table_is_inclusive() {
        let forms = inflections("fly");
        for expected in [
            "fly", "flies", "flied", "flying", "flyer", "flyest", "flily",
        ] {
            assert!(forms.contains(&expected.to_string()), "missing {expected}");
        }
        let forms = inflections("run");
        for expected in [
            "run", "runs", "runned", "running", "runner", "runnest", "runly",
        ] {
            assert!(forms.contains(&expected.to_string()), "missing {expected}");
        }
    }
}
