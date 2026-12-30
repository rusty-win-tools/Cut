use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;

pub const MAX_DURATION: u64 = 7 * 24 * 60 * 60 * 1000;
pub const MAX_LINES: usize = 50_000;
pub const MAX_TEXT: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    pub cue: usize,
    pub sentence: usize,
    pub start_ms: u64,
    pub end_ms: u64,
    pub estimated: bool,
    pub original: String,
    pub text: String,
    pub removed: bool,
    #[serde(default)]
    pub preserve_gap: bool,
}

pub fn clock(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

fn timestamp(raw: &str) -> Result<u64> {
    let (time, fraction) = raw.split_once([',', '.']).context("Missing milliseconds")?;
    let fields: Vec<_> = time.split(':').collect();
    let (hours, minutes, seconds) = match fields.as_slice() {
        [h, m, s] => (*h, *m, *s),
        [m, s] => ("00", *m, *s),
        _ => bail!("Expected HH:MM:SS.mmm or MM:SS.mmm"),
    };
    ensure!(
        hours.len() <= 3
            && minutes.len() == 2
            && seconds.len() == 2
            && fraction.len() == 3
            && [hours, minutes, seconds, fraction]
                .iter()
                .all(|v| { !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()) }),
        "Invalid timestamp: {raw}"
    );
    let (m, s) = (minutes.parse::<u64>()?, seconds.parse::<u64>()?);
    ensure!(m < 60 && s < 60, "Invalid timestamp: {raw}");
    Ok(((hours.parse::<u64>()? * 60 + m) * 60 + s) * 1000 + fraction.parse::<u64>()?)
}

fn plain(raw: &str) -> String {
    let mut result = String::new();
    let mut tail = raw;
    while let Some((before, rest)) = tail.split_once('<') {
        result.push_str(before);
        let Some((tag, after)) = rest.split_once('>') else {
            result.push('<');
            tail = rest;
            break;
        };
        let name = tag
            .trim_start_matches('/')
            .split([' ', '.'])
            .next()
            .unwrap_or("");
        if !matches!(
            name,
            "b" | "i" | "u" | "font" | "v" | "c" | "lang" | "ruby" | "rt"
        ) && timestamp(tag).is_err()
        {
            result.push('<');
            result.push_str(tag);
            result.push('>');
        }
        tail = after;
    }
    result.push_str(tail);
    result
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

pub fn valid_text(text: &str) -> bool {
    !text.trim().is_empty()
        && text.chars().count() <= MAX_TEXT
        && !text.contains(['\0', '\r', '\n'])
}

fn cue(block: &[&str], number: usize, lines: &mut Vec<Line>) -> Result<()> {
    let timing = usize::from(!block[0].contains("-->"));
    let (from, to) = block
        .get(timing)
        .and_then(|line| line.split_once("-->"))
        .context("Missing start --> end")?;
    let start = timestamp(from.trim())?;
    let end = timestamp(to.split_whitespace().next().context("Missing end")?)?;
    ensure!(
        start < end && end <= MAX_DURATION,
        "Invalid duration (maximum 7 days)"
    );
    if let Some(previous) = lines.last() {
        ensure!(
            previous.end_ms <= start,
            "Overlaps the previous cue, which ends at {}. Use non-overlapping captions.",
            clock(previous.end_ms)
        );
    }
    let body = &block[timing + 1..];
    ensure!(
        !body.iter().any(|s| s
            .split_once("-->")
            .is_some_and(|(t, _)| timestamp(t.trim()).is_ok())),
        "Separate cues with an empty line"
    );
    let text = plain(&body.join(" "));
    ensure!(
        valid_text(&text),
        "Expected 1–{MAX_TEXT} caption characters"
    );
    let parts: Vec<_> = text
        .split_sentence_bounds()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    ensure!(
        end - start >= parts.len() as u64,
        "Too many sentences for this cue"
    );
    ensure!(
        lines.len() + parts.len() <= MAX_LINES,
        "Limit: {MAX_LINES} sentence parts"
    );

    // A caption only times the whole cue. Interpolate interior boundaries by
    // character count, reserving at least 1 ms for each remaining sentence.
    let total = parts.iter().map(|s| s.chars().count() as u64).sum::<u64>();
    let mut consumed = 0;
    let mut begin = start;
    for (i, part) in parts.iter().enumerate() {
        consumed += part.chars().count() as u64;
        let finish = (start + (end - start) * consumed / total)
            .clamp(begin + 1, end - (parts.len() - i - 1) as u64);
        let sentence = match lines.last() {
            Some(last)
                if i == 0
                    && start - last.end_ms <= 750
                    && !last
                        .original
                        .ends_with(['.', '?', '!', '…', '。', '！', '？'])
                    && part.starts_with(char::is_lowercase) =>
            {
                last.sentence
            }
            Some(last) => last.sentence + 1,
            None => 1,
        };
        lines.push(Line {
            cue: number,
            sentence,
            start_ms: begin,
            end_ms: finish,
            estimated: parts.len() > 1,
            original: part.to_string(),
            text: part.to_string(),
            removed: false,
            preserve_gap: false,
        });
        begin = finish;
    }
    Ok(())
}

pub fn parse(input: &str) -> Result<Vec<Line>> {
    let input = input.trim_start_matches('\u{feff}');
    let source: Vec<_> = input.lines().map(str::trim).collect();
    let mut blocks = source
        .split(|s| s.is_empty())
        .filter(|block| !block.is_empty())
        .peekable();
    let webvtt = blocks
        .peek()
        .is_some_and(|first| first[0].split_whitespace().next() == Some("WEBVTT"));
    if webvtt {
        let header = blocks.next().unwrap();
        ensure!(
            !header.iter().any(|s| s.contains("-->")),
            "Add a blank line after WEBVTT"
        );
    }
    let mut lines = Vec::new();
    let mut number = 0;
    for block in blocks {
        if webvtt
            && matches!(
                block[0].split_whitespace().next(),
                Some("NOTE" | "STYLE" | "REGION")
            )
            && !block[0].contains("-->")
        {
            continue;
        }
        number += 1;
        cue(block, number, &mut lines).with_context(|| format!("Cue {number}"))?;
    }
    ensure!(!lines.is_empty(), "No timed SRT or WebVTT cues to edit");
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equivalent_srt_and_webvtt_despite_settings_labels_markup_and_newlines() {
        let srt = parse(&format!(
            "\u{feff}{}",
            include_str!(r"fixtures\scene.srt").replace('\n', "\r\n")
        ))
        .unwrap();
        let vtt = parse(include_str!(r"fixtures\scene.vtt")).unwrap();
        assert_eq!(srt, vtt);
        assert_eq!(srt[2].text, "The sky is blue.");
        assert_eq!((srt[0].start_ms, srt[2].end_ms), (250, 4750));
    }

    #[test]
    fn rejects_ambiguous_or_out_of_range_timing() {
        for bad in [
            "00:00.000 --> 00:00.000\nHello.",
            "00:60.000 --> 01:05.000\nHello.",
            "99:99:99,100 --> 999:02:01,010\nHello.",
            "00:00.000 --> 00:02.000\nHi.\n\n00:01.000 --> 00:03.000\nHi.",
            "00:00.000 --> 00:02.000\nHi.\n00:02.000 --> 00:03.000\nHi.",
            "WEBVTT\n\nNOTE No cues",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn interior_boundaries_are_estimated_and_partial_sentences_stay_linked() {
        let lines =
            parse("00:00.500 --> 00:02.500\nFirst. Second\n\n00:02.750 --> 00:03.500\nhalf.")
                .unwrap();
        assert_eq!(lines.len(), 3);
        assert_eq!((lines[0].end_ms, lines[1].start_ms), (1500, 1500));
        assert!(lines[1].estimated);
        assert_ne!(lines[0].sentence, lines[1].sentence);
        assert_eq!(lines[1].sentence, lines[2].sentence);
    }
}
