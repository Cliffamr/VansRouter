//! What `JSON.parse` says about a text it cannot read. These words reach
//! clients, for example when a provider answers with a web page.

use crate::js;

/// Characters shown on either side of the place that is wrong.
const CONTEXT: usize = 10;

struct Scanner {
    text: Vec<u16>,
    at: usize,
}
/// Position in the text, and the reason; without one the character itself is it.
type Wrong = Option<&'static str>;

impl Scanner {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).map(|c| u8::try_from(*c).unwrap_or(0xFF))
    }
    fn skip_space(&mut self) -> Option<u8> {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
        self.peek()
    }
    fn next_is(&mut self, c: u8) -> bool {
        let found = self.skip_space() == Some(c);
        self.at += usize::from(found);
        found
    }
    fn digits(&mut self) -> bool {
        let from = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.at += 1;
        }
        self.at > from
    }

    fn string(&mut self) -> Result<(), Wrong> {
        self.at += 1;
        loop {
            match self.peek() {
                None => return Err(Some("Unterminated string in JSON")),
                Some(b'"') => break,
                Some(b'\\') => {
                    self.at += 1;
                    match self.peek() {
                        None => return Err(Some("Unterminated string in JSON")),
                        Some(b'u') => {
                            for _ in 0..4 {
                                self.at += 1;
                                if !self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                                    return Err(Some("Bad Unicode escape in JSON"));
                                }
                            }
                        }
                        Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => {}
                        Some(_) => return Err(Some("Bad escaped character in JSON")),
                    }
                }
                Some(c) if c < 0x20 => return Err(Some("Bad control character in string literal in JSON")),
                Some(_) => {}
            }
            self.at += 1;
        }
        self.at += 1;
        Ok(())
    }
    fn number(&mut self) -> Result<(), Wrong> {
        let negative = self.peek() == Some(b'-');
        self.at += usize::from(negative);
        if self.peek() == Some(b'0') {
            self.at += 1;
            if self.peek().is_some_and(|c| c.is_ascii_digit()) {
                return Err(Some("Unexpected number in JSON"));
            }
        } else if !self.digits() {
            return Err(Some("No number after minus sign in JSON"));
        }
        if self.peek() == Some(b'.') {
            self.at += 1;
            if !self.digits() {
                return Err(Some("Unterminated fractional number in JSON"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            self.at += usize::from(matches!(self.peek(), Some(b'+' | b'-')));
            if !self.digits() {
                return Err(Some("Exponent part is missing a number in JSON"));
            }
        }
        Ok(())
    }
    fn word(&mut self, word: &str) -> Result<(), Wrong> {
        for c in word.bytes() {
            if self.peek() != Some(c) {
                return Err(None);
            }
            self.at += 1;
        }
        Ok(())
    }
    fn key(&mut self, why: &'static str) -> Result<(), Wrong> {
        if self.skip_space() != Some(b'"') {
            return Err(Some(why));
        }
        self.string()?;
        if self.next_is(b':') { Ok(()) } else { Err(Some("Expected ':' after property name in JSON")) }
    }
    fn value(&mut self) -> Result<(), Wrong> {
        // Whether each open bracket is one of an object.
        let mut open: Vec<bool> = vec![];
        loop {
            match self.skip_space() {
                Some(b'"') => self.string()?,
                Some(b'-' | b'0'..=b'9') => self.number()?,
                Some(b't') => self.word("true")?,
                Some(b'f') => self.word("false")?,
                Some(b'n') => self.word("null")?,
                Some(b'{') => {
                    self.at += 1;
                    if !self.next_is(b'}') {
                        self.key("Expected property name or '}' in JSON")?;
                        open.push(true);
                        continue;
                    }
                }
                Some(b'[') => {
                    self.at += 1;
                    if !self.next_is(b']') {
                        open.push(false);
                        continue;
                    }
                }
                _ => return Err(None),
            }
            loop {
                let Some(object) = open.last() else {
                    return if self.skip_space().is_some() { Err(Some("Unexpected non-whitespace character after JSON")) } else { Ok(()) };
                };
                if self.next_is(b',') {
                    if *object {
                        self.key("Expected double-quoted property name in JSON")?;
                    }
                    break;
                }
                let (end, why) = if *object { (b'}', "Expected ',' or '}' after property value in JSON") } else { (b']', "Expected ',' or ']' after array element in JSON") };
                if !self.next_is(end) {
                    return Err(Some(why));
                }
                open.pop();
            }
        }
    }

    /// `at position 5 (line 1 column 6)`
    fn place(&self) -> String {
        let (mut line, mut start, mut i) = (1, 0, 0);
        while i < self.at {
            let c = self.text[i];
            if c == 13 && i + 1 < self.at && self.text[i + 1] == 10 {
                i += 1;
            }
            i += 1;
            if matches!(c, 10 | 13) {
                (line, start) = (line + 1, i);
            }
        }
        format!("at position {} (line {line} column {})", self.at, self.at - start + 1)
    }
}

/// The message of the `SyntaxError`; empty when there is nothing wrong.
pub fn message(text: &str) -> String {
    let mut s = Scanner { text: text.encode_utf16().collect(), at: 0 };
    let Err(why) = s.value() else { return String::new() };
    if let Some(why) = why {
        return format!("{why} {}", s.place());
    }
    match s.peek() {
        None => return "Unexpected end of JSON input".into(),
        Some(b'"') => return format!("Unexpected string in JSON {}", s.place()),
        Some(b'-' | b'0'..=b'9') => return format!("Unexpected number in JSON {}", s.place()),
        Some(_) => {}
    }
    if matches!(text, "[object Object]" | "NaN" | "Infinity" | "undefined") {
        return format!("\"{text}\" is not valid JSON");
    }
    let (at, all) = (s.at, s.text.len());
    let (from, to) = match () {
        () if all <= 2 * CONTEXT => (0, all),
        () if at < CONTEXT => (0, at + CONTEXT),
        () if at < all - CONTEXT => (at - CONTEXT, at + CONTEXT),
        () => (at - CONTEXT, all),
    };
    let cut = |from: usize, to: usize| js::slice(text, from as isize, Some(to as isize));
    let [before, after] = [(from > 0), (to < all)].map(|cut| if cut { "..." } else { "" });
    format!("Unexpected token '{}', {before}\"{}\"{after} is not valid JSON", cut(at, at + 1), cut(from, to))
}
