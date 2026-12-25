//! Content stream tokenizer.
//!
//! Unlike a decode/encode round trip, every operator keeps the byte range it
//! came from. Edits splice those ranges, so everything the user did not touch
//! stays byte-for-byte identical.

use std::ops::Range;

#[derive(Clone, Debug, PartialEq)]
pub enum Token {
    Num(f64),
    Str(Vec<u8>),
    Name(Vec<u8>),
    Array(Vec<Token>),
    /// Dictionaries are only needed verbatim, which their byte range covers.
    Dict,
    Other,
}

impl Token {
    pub fn num(&self) -> Option<f64> {
        if let Token::Num(n) = self { Some(*n) } else { None }
    }
}

#[derive(Clone, Debug)]
pub struct Op {
    /// Operands and operator.
    pub range: Range<usize>,
    pub name: Vec<u8>,
    pub args: Vec<Token>,
}

impl Op {
    pub fn nums<const N: usize>(&self) -> Option<[f64; N]> {
        // Extra leading operands are ignored, as viewers do.
        let tail = self.args.get(self.args.len().checked_sub(N)?..)?;
        let mut out = [0.0; N];
        for (o, t) in out.iter_mut().zip(tail) {
            *o = t.num()?;
        }
        Some(out)
    }

    pub fn name_arg(&self) -> Option<&[u8]> {
        self.args.iter().find_map(|t| if let Token::Name(n) = t { Some(&n[..]) } else { None })
    }
}

pub fn is_space(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}

fn is_delim(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn is_regular(b: u8) -> bool {
    !is_space(b) && !is_delim(b)
}

const MAX_DEPTH: usize = 64;

pub struct Lexer<'a> {
    data: &'a [u8],
    pub pos: usize,
}

pub enum Lexeme {
    Operand(Token),
    Keyword(Vec<u8>),
}

impl<'a> Lexer<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    fn skip_space(&mut self) {
        while let Some(b) = self.peek() {
            if b == b'%' {
                while self.peek().is_some_and(|b| b != b'\n' && b != b'\r') {
                    self.pos += 1;
                }
            } else if is_space(b) {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    /// Next operand or keyword; `None` at the end of the data.
    pub fn next_lexeme(&mut self) -> Option<Lexeme> {
        self.lexeme(0)
    }

    fn lexeme(&mut self, depth: usize) -> Option<Lexeme> {
        self.skip_space();
        let b = self.peek()?;
        let token = match b {
            b'(' => Token::Str(self.literal_string()),
            b'<' if self.data.get(self.pos + 1) == Some(&b'<') => {
                self.pos += 2;
                self.collect_until(b'>', depth);
                Token::Dict
            }
            b'<' => Token::Str(self.hex_string()),
            b'[' => {
                self.pos += 1;
                Token::Array(self.collect_until(b']', depth))
            }
            b'/' => Token::Name(self.name()),
            b')' | b'>' | b']' | b'{' | b'}' => {
                self.pos += 1;
                Token::Other
            }
            _ => {
                let start = self.pos;
                while self.peek().is_some_and(is_regular) {
                    self.pos += 1;
                }
                let word = &self.data[start..self.pos];
                match parse_number(word) {
                    Some(n) => Token::Num(n),
                    None if matches!(word, b"true" | b"false" | b"null") => Token::Other,
                    None => return Some(Lexeme::Keyword(word.to_vec())),
                }
            }
        };
        Some(Lexeme::Operand(token))
    }

    fn collect_until(&mut self, close: u8, depth: usize) -> Vec<Token> {
        let mut out = vec![];
        loop {
            self.skip_space();
            match self.peek() {
                None => break,
                Some(b) if b == close => {
                    self.pos += 1;
                    if close == b'>' && self.peek() == Some(b'>') {
                        self.pos += 1;
                    }
                    break;
                }
                // Hostile nesting: flatten instead of overflowing the stack.
                Some(b'[' | b'<') if depth >= MAX_DEPTH => self.pos += 1,
                Some(_) => {
                    if let Some(Lexeme::Operand(t)) = self.lexeme(depth + 1) {
                        out.push(t);
                    }
                }
            }
        }
        out
    }

    fn name(&mut self) -> Vec<u8> {
        self.pos += 1;
        let mut out = vec![];
        while let Some(b) = self.peek().filter(|b| is_regular(*b)) {
            self.pos += 1;
            let hex = |i: usize| self.data.get(i).and_then(|b| (*b as char).to_digit(16));
            match (b, hex(self.pos), hex(self.pos + 1)) {
                (b'#', Some(h), Some(l)) => {
                    out.push((h * 16 + l) as u8);
                    self.pos += 2;
                }
                _ => out.push(b),
            }
        }
        out
    }

    fn hex_string(&mut self) -> Vec<u8> {
        self.pos += 1;
        let mut digits = vec![];
        while let Some(b) = self.peek() {
            self.pos += 1;
            if b == b'>' {
                break;
            }
            if let Some(d) = (b as char).to_digit(16) {
                digits.push(d as u8);
            }
        }
        digits.chunks(2).map(|c| c[0] * 16 + c.get(1).copied().unwrap_or(0)).collect()
    }

    fn literal_string(&mut self) -> Vec<u8> {
        self.pos += 1;
        let mut out = vec![];
        let mut depth = 1;
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'(' => {
                    depth += 1;
                    out.push(b);
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    out.push(b);
                }
                b'\\' => {
                    let Some(e) = self.peek() else { break };
                    self.pos += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'\r' => {
                            if self.peek() == Some(b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut v = (e - b'0') as u32;
                            for _ in 0..2 {
                                match self.peek() {
                                    Some(d @ b'0'..=b'7') => {
                                        v = v * 8 + (d - b'0') as u32;
                                        self.pos += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(v as u8);
                        }
                        other => out.push(other),
                    }
                }
                b'\r' => {
                    if self.peek() == Some(b'\n') {
                        self.pos += 1;
                    }
                    out.push(b'\n');
                }
                _ => out.push(b),
            }
        }
        out
    }

    /// Called just after `ID`: skip binary image data up to and including `EI`.
    fn skip_inline_image(&mut self) {
        if self.peek().is_some_and(is_space) {
            self.pos += 1;
        }
        let d = self.data;
        let mut i = self.pos;
        while i + 1 < d.len() {
            let before = i == self.pos || is_space(d[i - 1]);
            if before && &d[i..i + 2] == b"EI" && d.get(i + 2).is_none_or(|b| !is_regular(*b)) {
                // Binary data can contain " EI " by accident. What follows a
                // real one is plain text.
                let tail = &d[i + 2..(i + 12).min(d.len())];
                if tail.iter().all(|b| is_space(*b) && *b != 0 || (32..127).contains(b)) {
                    self.pos = i + 2;
                    return;
                }
            }
            i += 1;
        }
        self.pos = d.len();
    }
}

fn parse_number(w: &[u8]) -> Option<f64> {
    let (neg, digits) = match w {
        // "--5" appears in the wild and is read as -5.
        [b'-', rest @ ..] => (true, rest.strip_prefix(b"-").unwrap_or(rest)),
        [b'+', rest @ ..] => (false, rest),
        _ => (false, w),
    };
    if !digits.iter().any(u8::is_ascii_digit)
        || !digits.iter().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-'))
    {
        return None;
    }
    // "12-34" also appears; everything from the inner minus on is noise.
    let end = digits.iter().position(|b| *b == b'-').unwrap_or(digits.len());
    let v: f64 = std::str::from_utf8(&digits[..end]).ok()?.parse().unwrap_or(0.0);
    Some(if neg { -v } else { v })
}

pub fn parse(data: &[u8]) -> Vec<Op> {
    let mut lx = Lexer::new(data);
    let mut ops = vec![];
    let mut args = vec![];
    let mut start = None;
    loop {
        lx.skip_space();
        let at = lx.pos;
        match lx.next_lexeme() {
            None => break,
            Some(Lexeme::Operand(t)) => {
                start.get_or_insert(at);
                args.push(t);
            }
            Some(Lexeme::Keyword(name)) => {
                if name == b"BI" {
                    // Fold the whole inline image into a single operator.
                    while let Some(l) = lx.next_lexeme() {
                        match l {
                            // Its color space can be one of the resources.
                            Lexeme::Operand(t) => args.push(t),
                            Lexeme::Keyword(k) if k == b"ID" => {
                                lx.skip_inline_image();
                                break;
                            }
                            Lexeme::Keyword(_) => {}
                        }
                    }
                }
                let from = start.take().unwrap_or(at);
                ops.push(Op { range: from..lx.pos, name, args: std::mem::take(&mut args) });
            }
        }
    }
    ops
}

/// Shortest decimal form that is precise enough for page coordinates.
pub fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return "0".into();
    }
    let s = format!("{v:.8}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_and_operands() {
        let src = b"q 1 0 0 -1.5 .5 --7 cm % note ) \n/F#31 12 Tf[(a\\)\\101(x))-20<414>]TJ Q";
        let ops = parse(src);
        let names: Vec<_> = ops.iter().map(|o| String::from_utf8_lossy(&o.name).into_owned()).collect();
        assert_eq!(names, ["q", "cm", "Tf", "TJ", "Q"]);
        assert_eq!(ops[1].nums::<6>().unwrap(), [1.0, 0.0, 0.0, -1.5, 0.5, -7.0]);
        assert_eq!(ops[2].name_arg().unwrap(), b"F1");
        assert_eq!(
            ops[3].args[0],
            Token::Array(vec![
                Token::Str(b"a)A(x)".to_vec()),
                Token::Num(-20.0),
                Token::Str(b"A@".to_vec())
            ])
        );
        assert_eq!(&src[ops[1].range.clone()], b"1 0 0 -1.5 .5 --7 cm");
    }

    #[test]
    fn inline_image_is_one_op() {
        let src = b"q BI /W 2 /H 1 /BPC 8 /CS /G ID \x01 EI \xff\x02 EI Q";
        let ops = parse(src);
        assert_eq!(ops.len(), 3);
        assert_eq!(ops[1].name, b"BI");
        assert!(ops[1].args.contains(&Token::Name(b"G".to_vec())), "{:?}", ops[1].args);
        assert!(src[ops[1].range.clone()].ends_with(b"\x02 EI"));
    }

    #[test]
    fn garbage_does_not_panic() {
        for s in [&b"((("[..], b"<<<<", b"[[[[", b"BI ID", b"\\", b">>]})", b"/", b"<4", b"- . -- +"] {
            parse(s);
        }
        parse(&b"[".repeat(100_000));
        parse(&b"<<".repeat(100_000));
    }

    #[test]
    fn numbers_never_use_exponents() {
        assert_eq!(fmt_num(1e-10), "0");
        assert_eq!(fmt_num(-1e-10), "0");
        assert_eq!(fmt_num(1234567.5), "1234567.5");
        assert_eq!(fmt_num(100.0), "100");
    }
}
