//! Reads words once more if the fast models were not sure of one of their letters.
//!
//! Uses a model of OpenOCRv2 (<https://huggingface.co/Yesianrohn/OpenOCRv2-CPU>, Apache
//! license). It knows worn and blurred letters better, but it is much slower. It is not
//! better at clear ones, leaves out spaces, and does not care which quotation marks and
//! dashes it sees. So it reads whole lines, but only changes the unclear words in them.
//! The lines are still found by the fast models.

use super::{Gray, Line, MIN_CONFIDENCE, Word, is_telling, letters_in};
use anyhow::{Context, Result};
use rten::Model;
use rten_tensor::NdTensor;
use rten_tensor::prelude::*;
use std::collections::HashSet;
use std::ops::Range;

/// Height of a line in pixels, as the model expects it.
const LINE_HEIGHT: usize = 32;
/// It was trained with pictures that are up to that many times as wide as high.
const MAX_RATIO: f64 = 20.0;
/// Space around a line, as parts of its height: above and below, in front and behind.
const PADDING: f64 = 0.12;
const FRONT: f64 = 0.3;
const BEHIND: f64 = 0.4;
/// The same in front of a word where a long line is divided.
const BETWEEN: f64 = 0.08;

/// A letter that is alone in its line is not read again if it was less certain.
const LIKELY: f32 = 0.3;

pub(super) struct SecondReader {
    model: Model,
    /// What the numbers from the model mean, from 1 on.
    alphabet: Vec<&'static str>,
    /// The letters in there.
    known: HashSet<char>,
    /// The letters that the fast model knows.
    expected: HashSet<char>,
    /// Words with a letter that is less certain are read again, from 0 to 1.
    limit: f32,
}

impl SecondReader {
    pub(super) fn load(limit: f32, expected: &[&str]) -> Result<SecondReader> {
        let model = Model::load_static_slice(include_bytes!("../../assets/ocr/again.onnx"));
        let alphabet: Vec<&str> = include_str!("../../assets/ocr/letters-again.txt").lines().collect();
        let all = |letters: &[&str]| letters.iter().flat_map(|l| l.chars()).collect();
        Ok(SecondReader {
            model: model.context("The model for reading unclear text cannot be loaded")?,
            known: all(&alphabet),
            expected: all(expected),
            alphabet,
            limit,
        })
    }

    /// Reads the unclear words of these lines again. They have to be upright.
    pub(super) fn correct(&self, page: &Gray, lines: &mut [Line]) -> Result<()> {
        for line in lines {
            // From the last one on, because one word can become several.
            for part in parts_of(line).into_iter().rev() {
                let is_unclear = line.words[part.clone()].iter().any(|w| w.certainty < self.limit);
                if is_unclear && let Some(text) = self.read_part(page, line, part.clone())? {
                    let words = self.corrected(&line.words[part.clone()], &text);
                    line.words.splice(part, words);
                }
            }
        }
        Ok(())
    }

    /// Whether this model sees the same single letter in a line, if that is at all likely. Both
    /// hardly ever see the same one in a drawing.
    pub(super) fn confirms(&self, page: &Gray, line: &Line) -> Result<bool> {
        let word = &line.words[0];
        if word.certainty < LIKELY || !word.text.chars().all(char::is_alphanumeric) {
            return Ok(false);
        }
        Ok(self.read_part(page, line, 0..1)?.is_some_and(|text| text.trim() == word.text))
    }

    /// Some words, with the unclear ones as this model has read them.
    fn corrected(&self, words: &[Word], text: &str) -> Vec<Word> {
        let new = matched(words, text);
        let word = |(old, new): (&Word, &String)| if self.is_better(old, new) { divided(old, new) } else { vec![old.clone()] };
        words.iter().zip(&new).flat_map(word).collect()
    }

    fn is_better(&self, old: &Word, new: &str) -> bool {
        let only_has = |text: &str, letters: &HashSet<char>| text.chars().all(|c| letters.contains(&c) || c == ' ');
        // It also knows Chinese, and sees that in dirt.
        let can_be_right = only_has(&old.text, &self.known) && only_has(new, &self.expected);
        old.certainty < self.limit && can_be_right && !plain(new).is_empty() && plain(new) != plain(&old.text)
    }

    /// Reads some of the words of a line.
    fn read_part(&self, page: &Gray, line: &Line, part: Range<usize>) -> Result<Option<String>> {
        let [start, end] = line.ends();
        if end.0 - start.0 < 1.0 {
            return Ok(None);
        }
        let front = if part.start == 0 { FRONT } else { BETWEEN };
        let from = line.words[part.start].start.0 - front * line.height;
        let last = line.words[part.end - 1].end.0;
        let to = line.words.get(part.end).map_or(last + BEHIND * line.height, |next| next.start.0 - BETWEEN * line.height);
        let picture = cut(page, line, from, to);
        let mut input = NdTensor::<f32, 4>::zeros([1, 3, LINE_HEIGHT, picture.width]);
        for (at, value) in picture.pixels.iter().enumerate() {
            for color in 0..3 {
                input[[0, color, at / picture.width, at % picture.width]] = f32::from(*value) / 127.5 - 1.0;
            }
        }
        let (ids, out) = (self.model.input_ids(), self.model.output_ids());
        let [scores] = self.model.run_n(vec![(ids[0], input.into())], [out[0]], None)?;
        let scores: NdTensor<f32, 3> = scores.try_into()?;
        // The first number stands for no letter.
        let letter = |number: usize| self.alphabet.get(number.checked_sub(1)?).copied();
        let read = letters_in(scores.slice(0), letter).filter(|(_, confidence)| *confidence >= MIN_CONFIDENCE);
        Ok(read.map(|(letters, _)| letters.iter().map(|l| l.text).collect()))
    }
}

/// Without the signs that this model does not tell apart.
fn plain(text: &str) -> String {
    text.trim().chars().filter(|c| is_telling(*c) || *c == ' ').collect()
}

/// What another reading of the same words says in place of each of them. It is found by
/// turning one text into the other with as few changes as possible.
fn matched(words: &[Word], text: &str) -> Vec<String> {
    // Each letter with the number of its word. A space belongs to the word before it.
    let letters = |(i, w): (usize, &Word)| w.text.chars().chain([' ']).map(move |c| (i, c)).collect::<Vec<_>>();
    let mut old: Vec<(usize, char)> = words.iter().enumerate().flat_map(letters).collect();
    old.pop();
    let new: Vec<char> = text.trim().chars().collect();
    // Leaving one out and adding the other is cheaper than turning a space into a letter.
    let change = |a: char, b: char| if a == b { 0 } else if a == ' ' || b == ' ' { 3 } else { 1 };
    // How many changes the rest of both takes, from each place on.
    let mut rest = vec![vec![0; new.len() + 1]; old.len() + 1];
    for i in (0..=old.len()).rev() {
        for j in (0..=new.len()).rev() {
            rest[i][j] = match (old.get(i), new.get(j)) {
                (Some((_, a)), Some(b)) => (rest[i + 1][j + 1] + change(*a, *b)).min(rest[i + 1][j] + 1).min(rest[i][j + 1] + 1),
                _ => old.len() - i + new.len() - j,
            };
        }
    }
    let mut out = vec![String::new(); words.len()];
    let (mut i, mut j) = (0, 0);
    while j < new.len() {
        match old.get(i) {
            Some((word, a)) if rest[i][j] == rest[i + 1][j + 1] + change(*a, new[j]) => {
                if *a != ' ' {
                    out[*word].push(new[j]);
                }
                (i, j) = (i + 1, j + 1);
            }
            Some(_) if rest[i][j] == rest[i + 1][j] + 1 => i += 1,
            at => {
                out[at.map_or(words.len() - 1, |(word, _)| *word)].push(new[j]);
                j += 1;
            }
        }
    }
    out
}

/// A word with another text. If that has spaces, it becomes several words.
fn divided(old: &Word, text: &str) -> Vec<Word> {
    let count = text.trim().chars().count() as f64;
    let at = |letter: usize| {
        let along = |a: f64, b: f64| a + (b - a) * letter as f64 / count;
        (along(old.start.0, old.end.0), along(old.start.1, old.end.1))
    };
    let mut from = 0;
    let mut words = text.trim().split(' ').peekable();
    let mut out = vec![];
    while let Some(word) = words.next() {
        let to = from + word.chars().count() + usize::from(words.peek().is_some());
        if !word.is_empty() {
            out.push(Word { text: word.into(), start: at(from), end: at(to), certainty: old.certainty });
        }
        from = to;
    }
    out
}

/// Which words of a line are read together, because all of them would be too long.
fn parts_of(line: &Line) -> Vec<Range<usize>> {
    let longest = (MAX_RATIO * (1.0 + 2.0 * PADDING) - FRONT - BEHIND) * line.height;
    let mut parts: Vec<Range<usize>> = vec![];
    for (i, word) in line.words.iter().enumerate() {
        match parts.last_mut() {
            Some(part) if word.end.0 - line.words[part.start].start.0 <= longest => part.end = i + 1,
            _ => parts.push(i..i + 1),
        }
    }
    parts
}

/// A line between two places, straight and in the size that the model expects.
fn cut(page: &Gray, line: &Line, from: f64, to: f64) -> Gray {
    let width = (to - from).round().max(2.0) as usize;
    let height = ((1.0 + 2.0 * PADDING) * line.height).round().max(2.0) as usize;
    let mut pixels = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            let (x, lower) = line.lower_edge(from + x as f64);
            pixels.push(page.sample(x, lower - (1.0 + PADDING) * line.height + y as f64).round() as u8);
        }
    }
    let ratio = (width as f64 / height as f64).round().clamp(2.0, MAX_RATIO) as usize;
    Gray { width, height, pixels }.resized(ratio * LINE_HEIGHT, LINE_HEIGHT)
}

#[cfg(test)]
mod tests {
    use super::{Line, Word, divided, matched, parts_of};

    fn line(words: &[(&str, f64)]) -> Line {
        let mut x = 5.0;
        let word = |(text, width): &(&str, f64)| {
            let start = (x, 50.0);
            x += width;
            Word { text: (*text).into(), start, end: (x, 50.0), certainty: 1.0 }
        };
        Line { words: words.iter().map(word).collect(), height: 10.0, confidence: 1.0 }
    }

    #[test]
    fn long_lines_are_divided_between_words() {
        // The numbers of the first word of each part and of the one behind it.
        let parts = |widths: &[f64]| -> Vec<(usize, usize)> {
            let line = line(&widths.iter().map(|w| ("word", *w)).collect::<Vec<_>>());
            parts_of(&line).into_iter().map(|part| (part.start, part.end)).collect()
        };
        // About 240 fit.
        assert_eq!(parts(&[100.0, 100.0]), [(0, 2)]);
        assert_eq!(parts(&[100.0, 100.0, 100.0, 100.0, 100.0]), [(0, 2), (2, 4), (4, 5)]);
        assert_eq!(parts(&[900.0, 100.0]), [(0, 1), (1, 2)], "a word is never divided");
    }

    #[test]
    fn each_word_gets_what_the_second_reading_says_there() {
        let matched = |old: &str, new: &str| {
            let words: Vec<(&str, f64)> = old.split(' ').map(|w| (w, 10.0)).collect();
            matched(&line(&words).words, new)
        };
        assert_eq!(matched("das ist aicht oneinander", "das ist nicht voneinander"), ["das", "ist", "nicht", "voneinander"]);
        // It leaves out spaces, and signs that it does not know.
        assert_eq!(matched("■ Uniper STOXX MDAX", "UnperSTOXXMDAX"), ["", "Unper", "STOXX", "MDAX"]);
        assert_eq!(matched("ist aufder Seite", "ist auf der Seite"), ["ist", "auf der", "Seite"]);
        assert_eq!(matched("a b", ""), ["", ""]);
    }

    #[test]
    fn a_word_that_was_two_is_divided() {
        let words = divided(&line(&[("aufder", 70.0)]).words[0], "auf der");
        let places: Vec<(&str, f64, f64)> = words.iter().map(|w| (&w.text[..], w.start.0, w.end.0)).collect();
        assert_eq!(places, [("auf", 5.0, 45.0), ("der", 45.0, 75.0)]);
    }
}
