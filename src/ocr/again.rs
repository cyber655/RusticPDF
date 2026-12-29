//! Reads lines once more in which the fast models were not sure of every letter.
//!
//! Uses a model of OpenOCRv2 (<https://huggingface.co/Yesianrohn/OpenOCRv2-CPU>, Apache
//! license). It knows worn and blurred letters better, but it is much slower, and not
//! better at clear ones. The lines are still found by the fast models.

use super::{Gray, Line, MIN_CONFIDENCE, Point, Word, letters_in, words_of};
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

pub(super) struct SecondReader {
    model: Model,
    /// What the numbers from the model mean, from 1 on.
    alphabet: Vec<&'static str>,
    /// The letters in there.
    known: HashSet<char>,
    /// The letters that the fast model knows.
    expected: HashSet<char>,
    /// Lines with a letter that is less certain are read again, from 0 to 1.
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

    /// Reads the unclear ones of these lines again. They have to be upright.
    pub(super) fn correct(&self, page: &Gray, lines: &mut [Line]) -> Result<()> {
        for line in lines.iter_mut().filter(|l| l.weakest < self.limit) {
            if let Some((words, confidence)) = self.read(page, line)? {
                (line.words, line.confidence) = (words, confidence);
            }
        }
        Ok(())
    }

    /// Returns nothing if the first reading is more likely to be right.
    fn read(&self, page: &Gray, line: &Line) -> Result<Option<(Vec<Word>, f32)>> {
        let [start, end] = line.ends();
        // Letters that this model does not know would get lost, such as "²".
        if end.0 - start.0 < 1.0 || !only_has(&line.words, &self.known) {
            return Ok(None);
        }
        let parts = parts_of(line);
        let (mut words, mut confidence) = (vec![], 0.0);
        for part in &parts {
            let Some((read, sure)) = self.read_part(page, line, part.clone())? else { return Ok(None) };
            words.extend(read);
            confidence += sure / parts.len() as f32;
        }
        // It also knows Chinese, and sees that in dirt.
        let is_likely = confidence >= MIN_CONFIDENCE && only_has(&words, &self.expected);
        Ok(is_likely.then_some((words, confidence)))
    }

    /// Reads some of the words of a line.
    fn read_part(&self, page: &Gray, line: &Line, part: Range<usize>) -> Result<Option<(Vec<Word>, f32)>> {
        let old = &line.words[part.clone()];
        let front = if part.start == 0 { FRONT } else { BETWEEN };
        let from = old[0].start.0 - front * line.height;
        let last = old[old.len() - 1].end;
        let to = line.words.get(part.end).map_or(last.0 + BEHIND * line.height, |next| next.start.0 - BETWEEN * line.height);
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
        let steps = scores.size(1) as f64;
        // The first number stands for no letter.
        let letter = |number: usize| self.alphabet.get(number.checked_sub(1)?).copied();
        let Some((letters, confidence)) = letters_in(scores.slice(0), letter) else { return Ok(None) };
        let read = words_of(&letters);
        if read.is_empty() {
            return Ok(None);
        }
        // The fast model tells more exactly where words start. Only if this one divides the
        // text into others, its own places are needed.
        let mut starts: Vec<Point> = if read.len() == old.len() {
            old.iter().map(|w| w.start).collect()
        } else {
            read.iter().map(|(_, place)| line.lower_edge(from + (to - from) * place.start / steps)).collect()
        };
        starts[0] = old[0].start;
        let end = |i: usize| starts.get(i + 1).copied().unwrap_or(last);
        let words = read.into_iter().enumerate().map(|(i, (text, _))| Word { text, start: starts[i], end: end(i) });
        Ok(Some((words.collect(), confidence)))
    }
}

fn only_has(words: &[Word], letters: &HashSet<char>) -> bool {
    words.iter().flat_map(|w| w.text.chars()).all(|c| letters.contains(&c))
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
    use super::{Line, Word, parts_of};

    #[test]
    fn long_lines_are_divided_between_words() {
        let line = |widths: &[f64]| {
            let mut x = 5.0;
            let word = |width: &f64| {
                let start = (x, 50.0);
                x += width;
                Word { text: "word".into(), start, end: (x, 50.0) }
            };
            Line { words: widths.iter().map(word).collect(), height: 10.0, confidence: 1.0, weakest: 0.5 }
        };
        // About 240 fit.
        assert_eq!(parts_of(&line(&[100.0, 100.0])), [0..2]);
        assert_eq!(parts_of(&line(&[100.0, 100.0, 100.0, 100.0, 100.0])), [0..2, 2..4, 4..5]);
        assert_eq!(parts_of(&line(&[900.0, 100.0])), [0..1, 1..2], "a word is never divided");
    }
}
