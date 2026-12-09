//! A small JSON reader and writer helpers, just enough for project files.
//!
//! The core library has no dependencies, so this is written by hand. Numbers
//! are kept as the text they were written with and converted by the caller,
//! so a decimal such as `0.1` goes straight to the exact `f32` it names with
//! no detour through another precision.

/// A parsed JSON value. Strings and numbers borrow from the input where they
/// can, which keeps big meshes from allocating once per number.
#[derive(Debug)]
pub(crate) enum Json<'a> {
    Null,
    /// Parsed for completeness; project files have no use for it yet.
    #[allow(dead_code)]
    Bool(bool),
    Num(&'a str),
    Str(String),
    Arr(Vec<Json<'a>>),
    Obj(Vec<(String, Json<'a>)>),
}

/// What went wrong and where, as a byte offset into the text.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ParseError {
    pub offset: usize,
    pub message: &'static str,
}

/// Deeper nesting than this is refused, so a hostile file of nothing but
/// opening brackets cannot overflow the stack.
const MAX_DEPTH: usize = 64;

pub(crate) fn parse(text: &str) -> Result<Json<'_>, ParseError> {
    let mut p = Parser {
        text,
        bytes: text.as_bytes(),
        pos: 0,
    };
    p.skip_space();
    let value = p.value(0)?;
    p.skip_space();
    if p.pos != p.bytes.len() {
        return Err(p.error("unexpected text after the end of the file's data"));
    }
    Ok(value)
}

/// Turn a byte offset into a 1-based line and column.
pub(crate) fn line_and_column(text: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(text.len());
    let before = &text.as_bytes()[..offset];
    let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
    let start = before
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    let column = String::from_utf8_lossy(&before[start..]).chars().count() + 1;
    (line, column)
}

struct Parser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn error(&self, message: &'static str) -> ParseError {
        ParseError {
            offset: self.pos,
            message,
        }
    }

    fn skip_space(&mut self) {
        while matches!(self.bytes.get(self.pos), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, byte: u8, message: &'static str) -> Result<(), ParseError> {
        if self.bytes.get(self.pos) == Some(&byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.error(message))
        }
    }

    fn word(&mut self, word: &str, value: Json<'a>) -> Result<Json<'a>, ParseError> {
        if self.bytes[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            Ok(value)
        } else {
            Err(self.error("unexpected text"))
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json<'a>, ParseError> {
        if depth > MAX_DEPTH {
            return Err(self.error("nested too deeply"));
        }
        match self.bytes.get(self.pos) {
            None => Err(self.error("the file ends too soon")),
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => Ok(Json::Str(self.string()?)),
            Some(b't') => self.word("true", Json::Bool(true)),
            Some(b'f') => self.word("false", Json::Bool(false)),
            Some(b'n') => self.word("null", Json::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.error("unexpected character")),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Json<'a>, ParseError> {
        self.pos += 1;
        let mut fields = Vec::new();
        self.skip_space();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(Json::Obj(fields));
        }
        loop {
            self.skip_space();
            if self.bytes.get(self.pos) != Some(&b'"') {
                return Err(self.error("expected a field name in quotes"));
            }
            let key = self.string()?;
            self.skip_space();
            self.eat(b':', "expected ':' after a field name")?;
            self.skip_space();
            let value = self.value(depth + 1)?;
            fields.push((key, value));
            self.skip_space();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Obj(fields));
                }
                _ => return Err(self.error("expected ',' or '}'")),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Json<'a>, ParseError> {
        self.pos += 1;
        let mut items = Vec::new();
        self.skip_space();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(Json::Arr(items));
        }
        loop {
            self.skip_space();
            items.push(self.value(depth + 1)?);
            self.skip_space();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Arr(items));
                }
                _ => return Err(self.error("expected ',' or ']'")),
            }
        }
    }

    fn number(&mut self) -> Result<Json<'a>, ParseError> {
        let start = self.pos;
        let digits = |p: &mut Parser| -> bool {
            let from = p.pos;
            while matches!(p.bytes.get(p.pos), Some(b'0'..=b'9')) {
                p.pos += 1;
            }
            p.pos > from
        };
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        // No leading zeros: "0" or a non-zero digit followed by more digits.
        if self.bytes.get(self.pos) == Some(&b'0') {
            self.pos += 1;
        } else if !digits(self) {
            return Err(self.error("expected a digit"));
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            if !digits(self) {
                return Err(self.error("expected a digit after the decimal point"));
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !digits(self) {
                return Err(self.error("expected a digit in the exponent"));
            }
        }
        Ok(Json::Num(&self.text[start..self.pos]))
    }

    fn hex4(&mut self) -> Result<u32, ParseError> {
        let end = self.pos + 4;
        let digits = self
            .text
            .get(self.pos..end)
            .ok_or_else(|| self.error("a \\u escape needs four hex digits"))?;
        let value = u32::from_str_radix(digits, 16)
            .ok()
            .filter(|_| digits.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| self.error("a \\u escape needs four hex digits"))?;
        self.pos = end;
        Ok(value)
    }

    fn string(&mut self) -> Result<String, ParseError> {
        self.pos += 1; // opening quote
        let mut out = String::new();
        let mut run = self.pos;
        loop {
            let Some(&b) = self.bytes.get(self.pos) else {
                return Err(self.error("a string is never closed"));
            };
            match b {
                b'"' => {
                    out.push_str(&self.text[run..self.pos]);
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    out.push_str(&self.text[run..self.pos]);
                    self.pos += 1;
                    let Some(&e) = self.bytes.get(self.pos) else {
                        return Err(self.error("a string is never closed"));
                    };
                    self.pos += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.hex4()?;
                            let code = if (0xD800..0xDC00).contains(&first) {
                                // The first half of a pair for a character
                                // outside the basic range: the second half
                                // must follow straight away.
                                if !self.bytes[self.pos..].starts_with(b"\\u") {
                                    return Err(self.error("half of a character pair"));
                                }
                                self.pos += 2;
                                let second = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&second) {
                                    return Err(self.error("half of a character pair"));
                                }
                                0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00)
                            } else {
                                first
                            };
                            out.push(
                                char::from_u32(code)
                                    .ok_or_else(|| self.error("not a valid character"))?,
                            );
                        }
                        _ => {
                            self.pos -= 1;
                            return Err(self.error("unknown escape in a string"));
                        }
                    }
                    run = self.pos;
                }
                0..=0x1f => return Err(self.error("a raw control character in a string")),
                _ => self.pos += 1,
            }
        }
    }
}

/// Append `s` as a JSON string, with quotes.
pub(crate) fn write_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(text: &str) -> Json<'_> {
        parse(text).unwrap_or_else(|e| panic!("{text:?}: {e:?}"))
    }
    fn err(text: &str) -> ParseError {
        parse(text).unwrap_err()
    }

    #[test]
    fn values() {
        assert!(matches!(ok(" null "), Json::Null));
        assert!(matches!(ok("true"), Json::Bool(true)));
        assert!(matches!(ok("[1, -2.5e3, 0]"), Json::Arr(v) if v.len() == 3));
        let Json::Obj(fields) = ok(r#"{"a": [], "b": {}, "c": "x"}"#) else {
            panic!()
        };
        assert_eq!(fields.len(), 3);
        // Numbers keep their text.
        let Json::Arr(v) = ok("[0.1]") else { panic!() };
        assert!(matches!(v[0], Json::Num("0.1")));
    }

    #[test]
    fn strings() {
        let Json::Str(s) = ok(r#""a\"b\\c\né😀 é 😀""#) else {
            panic!()
        };
        assert_eq!(s, "a\"b\\c\né😀 é 😀");
        for bad in [
            r#""abc"#,
            r#""\x""#,
            r#""\ud83d""#,
            r#""\ude00""#,
            "\"a\nb\"",
            r#""\u12""#,
            r#""\u12g4""#,
        ] {
            parse(bad).unwrap_err();
        }
    }

    #[test]
    fn numbers_follow_the_json_grammar() {
        for good in ["0", "-0", "10", "1.5", "1e5", "1E+5", "-1.5e-3"] {
            ok(good);
        }
        for bad in ["01", "-", "1.", ".5", "1e", "+1", "0x10", "1.5.2", "--1"] {
            parse(bad).unwrap_err();
        }
    }

    #[test]
    fn structure_errors() {
        for bad in [
            "",
            "[",
            "[1,",
            "[1 2]",
            "{\"a\"}",
            "{\"a\":1,}",
            "{1:2}",
            "[1,]",
            "nul",
            "tru",
            "[1] x",
            "{\"a\":1 \"b\":2}",
        ] {
            parse(bad).unwrap_err();
        }
        assert_eq!(err("[1, ?]").offset, 4);
    }

    #[test]
    fn nesting_is_limited() {
        let deep = "[".repeat(10_000);
        assert_eq!(err(&deep).message, "nested too deeply");
        let fine = format!("{}{}", "[".repeat(50), "]".repeat(50));
        ok(&fine);
    }

    #[test]
    fn line_and_column_counts() {
        let text = "ab\ncd\néf";
        assert_eq!(line_and_column(text, 0), (1, 1));
        assert_eq!(line_and_column(text, 4), (2, 2));
        // After the two-byte é, in characters not bytes.
        assert_eq!(line_and_column(text, text.len()), (3, 3));
        assert_eq!(line_and_column(text, 999), (3, 3));
    }

    #[test]
    fn writing_strings_round_trips() {
        for s in [
            "",
            "plain",
            "quo\"te",
            "back\\slash",
            "line\nbreak\ttab\r",
            "\u{1}\u{1f}",
            "é😀",
            "\u{2028}",
        ] {
            let mut out = String::new();
            write_string(&mut out, s);
            let Json::Str(back) = ok(&out) else { panic!() };
            assert_eq!(back, s);
        }
    }
}
