//! The LLM side of generation, over an OpenAI-compatible chat-completions
//! gateway: propose theme answers, write every clue, and judge each result.
//!
//! A writer proposes and a strict judge disposes: nothing ships unless the
//! judge accepted it. A weak clue is rewritten; a too-basic answer is dropped
//! from the grid. A failing gateway is retried and then fails the job; an entry
//! the model gives no usable verdict on is not accepted (fail closed).
//!
//! Config: `JUDGE_BASE_URL`, `JUDGE_MODEL`, `JUDGE_API_KEY`; optional
//! `JUDGE_WRITER_MODEL` (default: the judge model), `JUDGE_BATCH_SIZE`,
//! `JUDGE_PASSES`, `JUDGE_TIMEOUT_SECS`. All three required vars unset => disabled (local dev
//! and CI ship unjudged WordNet glosses); partially set => the job fails.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

const CONNECT_TIMEOUT_SECS: u64 = 10;
/// Default per-request timeout: measured against aigw, a saturated local
/// backend runs at ~7 tok/s and 6 items took 133 s; 21 items blew a 150 s
/// budget. 300 s for a small batch leaves headroom without hanging a job for
/// ever.
pub const DEFAULT_TIMEOUT_SECS: u64 = 300;
/// Default batch size: small on purpose — output tokens dominate latency on
/// the slow backend, and verdicts are terse (index + accept only).
pub const DEFAULT_BATCH_SIZE: usize = 8;
/// How often an entry must be accepted, each time by a fresh request. The judge
/// is noisy: on 54 hand-labelled clues one look caught 81% of the bad ones and
/// two caught 89%, while keeping 88% of the good ones.
const DEFAULT_PASSES: usize = 2;
/// Total attempts per batch (two small retries), then the job fails.
const ATTEMPTS: usize = 3;
const RETRY_BACKOFF_MS: u64 = 500;
/// A reply runs to about 4,000 tokens, thinking included. Now and then the model
/// thinks without end (22,000 seen); cut that off and retry instead of waiting
/// for the timeout.
const MAX_REPLY_TOKENS: u32 = 8_000;
/// How many theme answers to ask the writer for.
const THEME_ANSWERS: usize = 24;

#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Accept,
    /// Why, for the writer's next try.
    BadClue(String),
    BadAnswer,
}

/// A grid entry that needs a clue.
pub struct Wanted {
    pub index: usize,
    pub answer: String,
    pub hint: String,
    /// Earlier clues, each with the editor's reason when there is one.
    pub rejected: Vec<String>,
}

pub struct JudgeConfig {
    pub base_url: String,
    pub model: String,
    pub writer_model: String,
    pub api_key: String,
    pub batch_size: usize,
    pub passes: usize,
    pub timeout_secs: u64,
}

pub enum JudgeSetup {
    /// No judge env at all: generation runs unjudged (local dev / CI).
    Disabled,
    /// Some but not all of JUDGE_BASE_URL / JUDGE_MODEL / JUDGE_API_KEY are
    /// set (names of the missing ones): callers must fail the job.
    Partial(Vec<&'static str>),
    Enabled(JudgeConfig),
}

/// Read the judge config from the environment. See the module docs for the
/// disabled / partial / enabled semantics; the "disabled" warn is logged once
/// per process so a long-running server does not spam it per job.
pub fn setup_from_env() -> JudgeSetup {
    let read = |k: &str| {
        std::env::var(k)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let base = read("JUDGE_BASE_URL");
    let model = read("JUDGE_MODEL");
    let key = read("JUDGE_API_KEY");
    // Optional tuning knobs: an invalid value is a performance problem, not a
    // correctness one — warn and fall back to the default.
    let knob = |k: &str, default: usize| match read(k) {
        None => default,
        Some(v) => match v.parse::<usize>() {
            Ok(n) if n > 0 => n,
            _ => {
                tracing::warn!("{k} is not a positive integer; using {default}");
                default
            }
        },
    };
    let timeout_knob = |k: &str, default: u64| match read(k) {
        None => default,
        Some(v) => match v.parse::<u64>() {
            Ok(n) if n > 0 => n,
            _ => {
                tracing::warn!("{k} is not a positive integer; using {default}");
                default
            }
        },
    };
    let batch_size = knob("JUDGE_BATCH_SIZE", DEFAULT_BATCH_SIZE);
    let passes = knob("JUDGE_PASSES", DEFAULT_PASSES);
    let timeout_secs = timeout_knob("JUDGE_TIMEOUT_SECS", DEFAULT_TIMEOUT_SECS);
    match (base, model, key) {
        (Some(base_url), Some(model), Some(api_key)) => JudgeSetup::Enabled(JudgeConfig {
            base_url,
            writer_model: read("JUDGE_WRITER_MODEL").unwrap_or_else(|| model.clone()),
            model,
            api_key,
            batch_size,
            passes,
            timeout_secs,
        }),
        (None, None, None) => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                tracing::warn!(
                    "clue judge disabled: JUDGE_BASE_URL / JUDGE_MODEL / JUDGE_API_KEY are not set; generated clues will not be reviewed"
                );
            });
            JudgeSetup::Disabled
        }
        (base, model, key) => {
            let mut missing = Vec::new();
            if base.is_none() {
                missing.push("JUDGE_BASE_URL");
            }
            if model.is_none() {
                missing.push("JUDGE_MODEL");
            }
            if key.is_none() {
                missing.push("JUDGE_API_KEY");
            }
            JudgeSetup::Partial(missing)
        }
    }
}

impl JudgeConfig {
    /// Shared HTTP client for judge batches: every request carries a timeout
    /// (`JUDGE_TIMEOUT_SECS`) so a wedged gateway fails the job instead of
    /// hanging it forever.
    pub fn client(&self) -> Result<reqwest::Client, String> {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(self.timeout_secs))
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECS))
            .build()
            .map_err(|e| format!("judge HTTP client: {e}"))
    }

    /// One chat request whose reply is read by `parse`. Failures are retried.
    /// A gateway that keeps failing is an error; a model that answers but never
    /// usably (garbled, or cut off while thinking) gives `None`.
    async fn ask<T>(
        &self,
        client: &reqwest::Client,
        model: &str,
        temperature: f64,
        system: &str,
        user: String,
        parse: impl Fn(&str) -> Result<T, String>,
    ) -> Result<Option<T>, String> {
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
        let mut last_err = None;
        for attempt in 0..ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(RETRY_BACKOFF_MS * attempt as u64)).await;
            }
            let body = json!({
                "model": model,
                // Hotter on each retry, so a runaway reply is not simply repeated.
                "temperature": temperature + 0.3 * attempt as f64,
                "max_tokens": MAX_REPLY_TOKENS,
                "messages": [
                    { "role": "system", "content": system },
                    { "role": "user", "content": user },
                ],
            });
            match send_once(client, &url, &self.api_key, &body).await {
                Ok(content) => match parse(&content) {
                    Ok(value) => return Ok(Some(value)),
                    Err(e) => {
                        tracing::warn!("unusable clue model reply: {e}");
                        last_err = None;
                    }
                },
                Err(e) => last_err = Some(e),
            }
        }
        match last_err {
            None => Ok(None),
            Some(e) => Err(format!("clue model failed after {ATTEMPTS} attempts: {e}")),
        }
    }

    /// Theme answers for `topic`, each with a short sense hint.
    pub async fn theme_answers(
        &self,
        client: &reqwest::Client,
        topic: &str,
        min_len: usize,
        max_len: usize,
    ) -> Result<Vec<(String, String)>, String> {
        let user = format!(
            "Topic: {topic}\nList {THEME_ANSWERS} answers for a themed newspaper crossword: specific, interesting words and names a solver would enjoy, from {min_len} to {max_len} letters. No basic words. Single words or run-together phrases, letters A-Z only.\nReply with ONLY JSON: {{\"answers\": [{{\"answer\": \"WORD\", \"hint\": \"what it means here\"}}]}}"
        );
        self.ask(client, &self.writer_model, 0.7, WRITER_PROMPT, user, |c| {
            parse_theme_answers(c, min_len, max_len)
        })
        .await?
        .ok_or_else(|| "no usable reply".to_string())
    }

    /// A title for the finished puzzle.
    pub async fn title(
        &self,
        client: &reqwest::Client,
        topic: &str,
        answers: &[&str],
    ) -> Result<String, String> {
        let user = format!(
            "Topic: {topic}\nWrite the title of this themed crossword: 2 to 5 words, playful, clearly about the topic, in title case. It must not contain any of the answers: {}.\nReply with ONLY JSON: {{\"title\": \"...\"}}",
            answers.join(", ")
        );
        self.ask(
            client,
            &self.writer_model,
            0.8,
            WRITER_PROMPT,
            user,
            parse_title,
        )
        .await?
        .ok_or_else(|| "no usable reply".to_string())
    }

    /// Write a clue for each of `wanted`; returns them by `Wanted::index`. Entries
    /// the writer gave nothing usable for are missing.
    pub async fn write_clues(
        &self,
        client: &reqwest::Client,
        wanted: &[Wanted],
        taken: &[String],
    ) -> Result<HashMap<usize, String>, String> {
        let mut user = String::from("Write one new clue for each entry.\n");
        for w in wanted {
            user.push_str(&format!("{}) {}", w.index, w.answer));
            if !w.hint.is_empty() {
                user.push_str(&format!(" [sense: {}]", w.hint));
            }
            if !w.rejected.is_empty() {
                user.push_str(&format!(
                    " [the editor rejected: {}; take a different angle]",
                    w.rejected.join(" / ")
                ));
            }
            user.push('\n');
        }
        if !taken.is_empty() {
            user.push_str(&format!(
                "Do not repeat these clues already in the puzzle: {}\n",
                taken.join(" / ")
            ));
        }
        user.push_str(
            "Reply with ONLY JSON: {\"clues\": [{\"index\": <number>, \"clue\": \"...\"}]}",
        );
        self.ask(
            client,
            &self.writer_model,
            0.8,
            WRITER_PROMPT,
            user,
            parse_clues,
        )
        .await
        .map(Option::unwrap_or_default)
    }

    /// Judge the `review` entries (indices into `puzzle`, all `(answer, clue)`
    /// pairs of the puzzle, so repeats are visible); one verdict per entry.
    /// Accepted entries are looked at again until they have passed `passes` times.
    pub async fn judge_batch(
        &self,
        client: &reqwest::Client,
        puzzle: &[(String, String)],
        review: &[usize],
    ) -> Result<Vec<Verdict>, String> {
        let count = puzzle.len();
        let mut verdicts = vec![Verdict::Accept; review.len()];
        for _ in 0..self.passes {
            let open: Vec<usize> = (0..review.len())
                .filter(|&k| verdicts[k] == Verdict::Accept)
                .collect();
            if open.is_empty() {
                break;
            }
            let indices: Vec<usize> = open.iter().map(|&k| review[k]).collect();
            let mut all = self
                .ask(
                    client,
                    &self.model,
                    0.0,
                    JUDGE_PROMPT,
                    user_prompt(puzzle, &indices),
                    |c| parse_verdicts(c, count),
                )
                .await?
                .unwrap_or_else(|| vec![Verdict::BadClue(String::new()); count]);
            for (k, i) in open.into_iter().zip(indices) {
                verdicts[k] = std::mem::replace(&mut all[i], Verdict::Accept);
            }
        }
        Ok(verdicts)
    }
}

const WRITER_PROMPT: &str = "You write clues for a major newspaper crossword. A good clue is short (usually 2 to 9 words), precise, and makes the solver think: wordplay, a fresh angle, a specific fact, a familiar phrase with a blank. Never a dictionary definition, never the obvious first association, never the answer or any form of it. Every clue must be factually correct: use only facts you are sure of. It must be able to replace the answer in a sentence, so part of speech, tense and number match exactly, and it must use a sense the answer really has.";

const JUDGE_PROMPT: &str = "You are the strict editor of a major newspaper crossword. Accept an entry only if you would print it. Reject the ANSWER (\"answer\") if it is too basic or childish for a newspaper puzzle, not a real word or name, or obscure junk. Otherwise reject the CLUE (\"clue\") if it reads like a dictionary or textbook definition, is simplistic or obvious, is inaccurate, gives the answer away, or repeats or nearly repeats another clue in the puzzle (reject the one under review; if both are under review keep the lower number). Check every entry for these faults: the answer could not replace the clue in a sentence (part of speech, tense and number must match, so \"what it does\" cannot clue a participle and a plural cannot clue a singular); a stated fact is wrong or invented; the clue uses a sense the answer does not have; a solver shown the answer would not see the link. Common idioms, pop culture and true trivia make good clues. When in doubt, reject.";

fn user_prompt(puzzle: &[(String, String)], review: &[usize]) -> String {
    let mut s = String::from("The whole puzzle (index, ANSWER: clue):\n");
    for (i, (answer, clue)) in puzzle.iter().enumerate() {
        s.push_str(&format!("{i}) {answer}: {clue}\n"));
    }
    let wanted: Vec<String> = review.iter().map(usize::to_string).collect();
    s.push_str(&format!(
        "\nReview only these indices: {}. Reply with ONLY JSON, one entry per reviewed index:\n{{\"verdicts\": [{{\"index\": <number>, \"reason\": \"the worst fault in at most 12 words, empty if none\", \"verdict\": \"accept\" | \"clue\" | \"answer\"}}]}}",
        wanted.join(", ")
    ));
    s
}

/// One POST + envelope decode. Verdict extraction is `parse_verdicts`.
async fn send_once(
    client: &reqwest::Client,
    url: &str,
    api_key: &str,
    body: &Value,
) -> Result<String, String> {
    let resp = client
        .post(url)
        .bearer_auth(api_key)
        .json(body)
        .send()
        .await
        .map_err(|e| format!("judge request failed: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("judge response unreadable: {e}"))?;
    if !status.is_success() {
        return Err(format!("judge HTTP {status}: {}", snippet(&text)));
    }
    let v: Value = serde_json::from_str(&text)
        .map_err(|e| format!("judge envelope is not JSON: {e}: {}", snippet(&text)))?;
    v["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| {
            format!(
                "judge response has no choices[0].message.content: {}",
                snippet(&text)
            )
        })
}

/// The JSON object in a reply, tolerating fences or prose around it.
fn object(content: &str) -> Result<Value, String> {
    let body = match (content.find('{'), content.rfind('}')) {
        (Some(a), Some(b)) if a < b => &content[a..=b],
        _ => return Err(format!("no JSON object: {}", snippet(content))),
    };
    serde_json::from_str(body).map_err(|e| format!("{e}: {}", snippet(body)))
}

/// The `key` array of a JSON reply.
fn array(content: &str, key: &str) -> Result<Vec<Value>, String> {
    object(content)?[key]
        .as_array()
        .cloned()
        .ok_or_else(|| format!("no \"{key}\" array: {}", snippet(content)))
}

fn parse_title(content: &str) -> Result<String, String> {
    object(content)?["title"]
        .as_str()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty() && t.chars().count() <= super::MAX_TITLE_CHARS)
        .ok_or_else(|| format!("no usable title: {}", snippet(content)))
}

/// One verdict per puzzle entry. Anything not explicitly accepted is rejected.
fn parse_verdicts(content: &str, count: usize) -> Result<Vec<Verdict>, String> {
    let mut out = vec![Verdict::BadClue(String::new()); count];
    for entry in array(content, "verdicts")? {
        let Some(slot) = entry["index"]
            .as_u64()
            .and_then(|i| out.get_mut(i as usize))
        else {
            continue;
        };
        *slot = match entry["verdict"].as_str() {
            Some("accept") => Verdict::Accept,
            Some("answer") => Verdict::BadAnswer,
            _ => Verdict::BadClue(snippet(entry["reason"].as_str().unwrap_or("").trim())),
        };
    }
    Ok(out)
}

fn parse_clues(content: &str) -> Result<HashMap<usize, String>, String> {
    Ok(array(content, "clues")?
        .iter()
        .filter_map(|e| {
            let clue = e["clue"].as_str()?.trim();
            (!clue.is_empty()).then(|| (e["index"].as_u64(), clue.to_string()))
        })
        .filter_map(|(i, clue)| Some((i? as usize, clue)))
        .collect())
}

/// Upper-cased A-Z answers within the grid's length range.
fn parse_theme_answers(
    content: &str,
    min_len: usize,
    max_len: usize,
) -> Result<Vec<(String, String)>, String> {
    Ok(array(content, "answers")?
        .iter()
        .filter_map(|e| {
            let answer: String = e["answer"]
                .as_str()?
                .chars()
                .filter(|c| !matches!(c, ' ' | '-' | '\''))
                .collect::<String>()
                .to_ascii_uppercase();
            let ok = (min_len..=max_len).contains(&answer.len())
                && answer.bytes().all(|b| b.is_ascii_uppercase());
            ok.then(|| (answer, e["hint"].as_str().unwrap_or("").trim().to_string()))
        })
        .collect())
}

fn snippet(s: &str) -> String {
    s.chars().take(160).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdicts_fail_closed() {
        let v = parse_verdicts(
            "```json\n{\"verdicts\": [{\"index\": 0, \"verdict\": \"accept\"}, {\"index\": 1, \"verdict\": \"answer\"}, {\"index\": 2, \"reason\": \"wrong tense\", \"verdict\": \"maybe\"}, {\"index\": 9, \"verdict\": \"accept\"}]}\n```",
            4,
        )
        .unwrap();
        use Verdict::*;
        assert_eq!(
            v,
            vec![
                Accept,
                BadAnswer,
                BadClue("wrong tense".into()),
                BadClue(String::new())
            ]
        );
        assert!(parse_verdicts("all fine", 2).is_err());
    }

    #[test]
    fn a_missing_empty_or_overlong_title_is_an_error() {
        assert_eq!(
            parse_title("```json\n{\"title\": \" Lost in Orbit \"}\n```").unwrap(),
            "Lost in Orbit"
        );
        assert!(parse_title(r#"{"title": "  "}"#).is_err());
        assert!(parse_title(r#"{"name": "x"}"#).is_err());
        assert!(parse_title(&format!(r#"{{"title": "{}"}}"#, "a".repeat(200))).is_err());
    }

    #[test]
    fn theme_answers_are_normalized_and_length_checked() {
        let v = parse_theme_answers(
            r#"{"answers": [{"answer": "Dark matter", "hint": "unseen mass"}, {"answer": "K2"}, {"answer": "AB"}]}"#,
            3,
            12,
        )
        .unwrap();
        assert_eq!(v, vec![("DARKMATTER".into(), "unseen mass".into())]);
    }
}
