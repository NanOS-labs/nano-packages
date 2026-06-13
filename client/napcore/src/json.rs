use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(i64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn get<'a>(&'a self, key: &str) -> Option<&'a Json> {
        if let Json::Obj(pairs) = self {
            for (k, v) in pairs {
                if k == key {
                    return Some(v);
                }
            }
        }
        None
    }

    pub fn as_str(&self) -> Option<&str> {
        if let Json::Str(s) = self { Some(s) } else { None }
    }

    pub fn as_arr(&self) -> Option<&[Json]> {
        if let Json::Arr(a) = self { Some(a) } else { None }
    }
}

// ---------------------------------------------------------------------------
// Recursive-descent parser
// ---------------------------------------------------------------------------

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(s: &'a str) -> Self {
        Parser { src: s.as_bytes(), pos: 0 }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.src.len()
            && matches!(self.src[self.pos], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        if self.pos < self.src.len() {
            let b = self.src[self.pos];
            self.pos += 1;
            Some(b)
        } else {
            None
        }
    }

    fn expect(&mut self, b: u8) -> Result<(), &'static str> {
        if self.bump() == Some(b) {
            Ok(())
        } else {
            Err("unexpected character")
        }
    }

    fn value(&mut self) -> Result<Json, &'static str> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => self.string().map(Json::Str),
            Some(b't') => self.literal(b"true", Json::Bool(true)),
            Some(b'f') => self.literal(b"false", Json::Bool(false)),
            Some(b'n') => self.literal(b"null", Json::Null),
            Some(b'-') | Some(b'0'..=b'9') => self.number(),
            _ => Err("unexpected character"),
        }
    }

    fn literal(&mut self, kw: &[u8], val: Json) -> Result<Json, &'static str> {
        for &b in kw {
            if self.bump() != Some(b) {
                return Err("invalid literal");
            }
        }
        Ok(val)
    }

    fn number(&mut self) -> Result<Json, &'static str> {
        let neg = if self.peek() == Some(b'-') {
            self.pos += 1;
            true
        } else {
            false
        };

        if !matches!(self.peek(), Some(b'0'..=b'9')) {
            return Err("invalid number");
        }

        let mut n: i64 = 0;
        while let Some(d @ b'0'..=b'9') = self.peek() {
            self.pos += 1;
            n = n.wrapping_mul(10).wrapping_add((d - b'0') as i64);
        }

        // Tolerate fractional part (truncate it)
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("invalid number");
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }

        if neg {
            n = -n;
        }
        Ok(Json::Num(n))
    }

    fn string(&mut self) -> Result<String, &'static str> {
        self.expect(b'"')?;
        let mut bytes: Vec<u8> = Vec::new();
        loop {
            match self.bump() {
                None => return Err("unterminated string"),
                Some(b'\n') => return Err("unterminated string"),
                Some(b'"') => {
                    return String::from_utf8(bytes).map_err(|_| "invalid utf8");
                }
                Some(b'\\') => match self.bump() {
                    Some(b'"') => bytes.push(b'"'),
                    Some(b'\\') => bytes.push(b'\\'),
                    Some(b'/') => bytes.push(b'/'),
                    Some(b'n') => bytes.push(b'\n'),
                    Some(b't') => bytes.push(b'\t'),
                    Some(b'r') => bytes.push(b'\r'),
                    Some(b'u') => {
                        for _ in 0..4 {
                            match self.bump() {
                                Some(b'0'..=b'9')
                                | Some(b'a'..=b'f')
                                | Some(b'A'..=b'F') => {}
                                _ => return Err("invalid unicode escape"),
                            }
                        }
                        bytes.push(b'?');
                    }
                    _ => return Err("invalid escape"),
                },
                Some(b) => bytes.push(b),
            }
        }
    }

    fn array(&mut self) -> Result<Json, &'static str> {
        self.expect(b'[')?;
        self.skip_ws();
        let mut arr: Vec<Json> = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Arr(arr));
        }
        loop {
            arr.push(self.value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws();
                    if self.peek() == Some(b']') {
                        return Err("trailing comma in array");
                    }
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Arr(arr));
                }
                _ => return Err("expected ',' or ']'"),
            }
        }
    }

    fn object(&mut self) -> Result<Json, &'static str> {
        self.expect(b'{')?;
        self.skip_ws();
        let mut pairs: Vec<(String, Json)> = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Obj(pairs));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err("expected string key");
            }
            let key = self.string()?;
            self.skip_ws();
            self.expect(b':')?;
            let val = self.value()?;
            pairs.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws();
                    if self.peek() == Some(b'}') {
                        return Err("trailing comma in object");
                    }
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Obj(pairs));
                }
                _ => return Err("expected ',' or '}'"),
            }
        }
    }
}

pub fn parse(s: &str) -> Result<Json, &'static str> {
    let mut p = Parser::new(s);
    p.skip_ws();
    if p.peek().is_none() {
        return Err("empty input");
    }
    let v = p.value()?;
    p.skip_ws();
    if p.peek().is_some() {
        return Err("trailing data");
    }
    Ok(v)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_package_response() {
        let s = r#"{"name":"doom","kind":"app","latest":"1.2.0",
                    "releases":[{"version":"1.0.0","url":"http://h/d.zip",
                    "sha256":"ab","size":3,"deps":["libnw"]}]}"#;
        let j = parse(s).unwrap();
        assert_eq!(j.get("name").unwrap().as_str(), Some("doom"));
        assert_eq!(j.get("latest").unwrap().as_str(), Some("1.2.0"));
        let rels = j.get("releases").unwrap().as_arr().unwrap();
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].get("size").unwrap(), &Json::Num(3));
        assert_eq!(
            rels[0].get("deps").unwrap().as_arr().unwrap()[0].as_str(),
            Some("libnw")
        );
    }

    #[test]
    fn primitives() {
        assert_eq!(parse("true").unwrap(), Json::Bool(true));
        assert_eq!(parse("false").unwrap(), Json::Bool(false));
        assert_eq!(parse("null").unwrap(), Json::Null);
        assert_eq!(parse("-42").unwrap(), Json::Num(-42));
        assert_eq!(
            parse("\"a\\nb\\t\\\"\\\\\\/\"").unwrap(),
            Json::Str("a\nb\t\"\\/".into())
        );
        assert_eq!(parse("[]").unwrap(), Json::Arr(alloc::vec![]));
        assert_eq!(parse("{}").unwrap(), Json::Obj(alloc::vec![]));
        assert_eq!(parse("3.9").unwrap(), Json::Num(3)); // fractional truncated
        // \uXXXX escape -> '?'
        assert_eq!(parse("\"\\u0041\"").unwrap(), Json::Str("?".into()));
        // nested arrays and objects
        assert_eq!(parse("[[]]").unwrap(), Json::Arr(alloc::vec![Json::Arr(alloc::vec![])]));
    }

    #[test]
    fn accessors_negative() {
        assert_eq!(Json::Num(1).get("x"), None); // get on non-obj
        assert_eq!(Json::Num(1).as_str(), None);
        assert_eq!(Json::Num(1).as_arr(), None);
        // get on obj: key not found
        assert_eq!(
            Json::Obj(alloc::vec![("y".into(), Json::Null)]).get("x"),
            None
        );
    }

    // -----------------------------------------------------------------------
    // Additional coverage tests
    // -----------------------------------------------------------------------

    #[test]
    fn value_unexpected_char() {
        // Line 89: `_ => Err("unexpected character")` in value()
        // A bare `@` is not a valid JSON value start.
        assert!(parse("@").is_err(), "bare @ should be an error");
        assert!(parse("!").is_err(), "bare ! should be an error");
    }

    #[test]
    fn number_invalid_after_minus() {
        // Line 111: `return Err("invalid number")` when '-' not followed by digit
        assert!(parse("-").is_err(), "bare minus should error");
        assert!(parse("-a").is_err(), "minus-alpha should error");
    }

    #[test]
    fn number_invalid_after_dot() {
        // Line 124: `return Err("invalid number")` when '.' not followed by digit
        assert!(parse("1.a").is_err(), "digit-dot-alpha should error");
        assert!(parse("1.").is_err(), "digit-dot-eof should error");
    }

    #[test]
    fn string_escape_r() {
        // Line 153: `Some(b'r') => bytes.push(b'\r')` — the \r escape
        assert_eq!(parse("\"\\r\"").unwrap(), Json::Str("\r".into()));
    }

    #[test]
    fn object_unexpected_char_after_value() {
        // Line 231: `_ => return Err("expected ',' or '}')` in object()
        assert!(parse("{\"a\":1 ?}").is_err(), "junk after value in object");
    }

    #[test]
    fn errors() {
        // Each input exercises a specific error branch:
        // "{bad"              -> object: key not '"' -> "expected string key"
        // ""                  -> empty input
        // "  "                -> empty after whitespace skip
        // "tru"               -> literal("true") mismatch -> "invalid literal"
        // "[1,]"              -> trailing comma in array
        // "{\"a\"}"           -> expect(':') sees '}' -> "unexpected character"
        // "{\"a\":1,}"        -> trailing comma in object
        // "\"unterminated"    -> bump() returns None -> "unterminated string"
        // "\"bad\\xescape\""  -> escape 'x' unrecognised -> "invalid escape"
        // "123 456"           -> trailing data after top-level value
        // "nul"               -> literal("null") mismatch -> "invalid literal"
        // "fals"              -> literal("false") mismatch -> "invalid literal"
        // "{1:2}"             -> object: key not '"' -> "expected string key"
        // "[1 2]"             -> array: after '1' sees '2' not ',' or ']'
        // "\"\\u00zz\""       -> invalid hex digit in \uXXXX -> "invalid unicode escape"
        // "\"\n\""            -> raw newline in string -> "unterminated string"
        for bad in [
            "{bad",
            "",
            "  ",
            "tru",
            "[1,]",
            "{\"a\"}",
            "{\"a\":1,}",
            "\"unterminated",
            "\"bad\\xescape\"",
            "123 456",
            "nul",
            "fals",
            "{1:2}",
            "[1 2]",
            "\"\\u00zz\"",
            "\"\n\"",
        ] {
            assert!(parse(bad).is_err(), "expected error for {:?}", bad);
        }
    }
}
