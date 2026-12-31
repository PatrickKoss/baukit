#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Specifier {
    pub(super) path: String,
    pub(super) line: usize,
}

#[derive(Debug)]
enum Token {
    Ident(String),
    Str(String, usize),
    Punct(u8),
    Other,
}

struct Cursor<'a> {
    source: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
}

impl<'a> Cursor<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            bytes: source.as_bytes(),
            pos: 0,
            line: 1,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_next(&self) -> Option<u8> {
        self.bytes.get(self.pos + 1).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.pos += 1;
        if byte == b'\n' {
            self.line += 1;
        }
        Some(byte)
    }

    fn skip_line_comment(&mut self) {
        while let Some(byte) = self.bump() {
            if byte == b'\n' {
                break;
            }
        }
    }

    fn skip_block_comment(&mut self) {
        while let Some(byte) = self.bump() {
            if byte == b'*' && self.peek() == Some(b'/') {
                self.bump();
                break;
            }
        }
    }

    fn read_quoted(&mut self, quote: u8) -> String {
        let mut out = String::new();
        while let Some(byte) = self.bump() {
            if byte == quote {
                break;
            }
            if byte == b'\\' {
                if let Some(escaped) = self.bump() {
                    out.push(char::from(escaped));
                }
                continue;
            }
            out.push(char::from(byte));
        }
        out
    }

    fn read_template(&mut self) -> Option<String> {
        let mut out = String::new();
        let mut has_expr = false;
        while let Some(byte) = self.bump() {
            if byte == b'`' {
                return (!has_expr).then_some(out);
            }
            if byte == b'\\' {
                if let Some(escaped) = self.bump() {
                    out.push(char::from(escaped));
                }
                continue;
            }
            if byte == b'$' && self.peek() == Some(b'{') {
                has_expr = true;
                self.bump();
                let mut depth: usize = 1;
                while depth > 0 {
                    match self.bump() {
                        Some(b'{') => depth += 1,
                        Some(b'}') => depth -= 1,
                        Some(_) => {}
                        None => return None,
                    }
                }
                continue;
            }
            out.push(char::from(byte));
        }
        None
    }

    fn read_ident(&mut self) -> String {
        let start = self.pos;
        while let Some(byte) = self.peek() {
            if is_ident_continue(byte) {
                self.bump();
            } else {
                break;
            }
        }
        self.source.get(start..self.pos).unwrap_or("").to_owned()
    }
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

fn is_ident_continue(byte: u8) -> bool {
    is_ident_start(byte) || byte.is_ascii_digit()
}

fn tokenize_js(source: &str) -> Vec<Token> {
    let mut cursor = Cursor::new(source);
    let mut tokens = Vec::new();
    while let Some(byte) = cursor.peek() {
        if byte.is_ascii_whitespace() {
            cursor.bump();
            continue;
        }
        if byte == b'/' && cursor.peek_next() == Some(b'/') {
            cursor.bump();
            cursor.bump();
            cursor.skip_line_comment();
            continue;
        }
        if byte == b'/' && cursor.peek_next() == Some(b'*') {
            cursor.bump();
            cursor.bump();
            cursor.skip_block_comment();
            continue;
        }
        if byte == b'\'' || byte == b'"' {
            let line = cursor.line;
            cursor.bump();
            tokens.push(Token::Str(cursor.read_quoted(byte), line));
            continue;
        }
        if byte == b'`' {
            let line = cursor.line;
            cursor.bump();
            if let Some(value) = cursor.read_template() {
                tokens.push(Token::Str(value, line));
            } else {
                tokens.push(Token::Other);
            }
            continue;
        }
        if is_ident_start(byte) {
            tokens.push(Token::Ident(cursor.read_ident()));
            continue;
        }
        if matches!(
            byte,
            b'(' | b')' | b',' | b'.' | b'{' | b'}' | b'*' | b';' | b'='
        ) {
            cursor.bump();
            tokens.push(Token::Punct(byte));
            continue;
        }
        cursor.bump();
        tokens.push(Token::Other);
    }
    tokens
}

pub(super) fn scan_js(source: &str) -> Vec<Specifier> {
    let tokens = tokenize_js(source);
    let mut specifiers = Vec::new();
    let mut in_import_export = false;
    let mut prev_dot = false;

    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Ident(word) if word == "import" && !prev_dot => match tokens.get(index + 1) {
                Some(Token::Punct(b'(')) => {
                    if let Some(Token::Str(path, line)) = tokens.get(index + 2) {
                        specifiers.push(Specifier {
                            path: path.clone(),
                            line: *line,
                        });
                    }
                }
                Some(Token::Str(path, line)) => {
                    specifiers.push(Specifier {
                        path: path.clone(),
                        line: *line,
                    });
                }
                Some(Token::Punct(b'.')) => {}
                _ => in_import_export = true,
            },
            Token::Ident(word) if word == "export" && !prev_dot => {
                in_import_export = true;
            }
            Token::Ident(word) if word == "from" && in_import_export && !prev_dot => {
                if let Some(Token::Str(path, line)) = tokens.get(index + 1) {
                    specifiers.push(Specifier {
                        path: path.clone(),
                        line: *line,
                    });
                    in_import_export = false;
                }
            }
            Token::Ident(word) if word == "new" && !prev_dot => {
                if let Some(spec) = match_new_url(&tokens, index) {
                    specifiers.push(spec);
                }
            }
            Token::Punct(b';' | b'=') => in_import_export = false,
            _ => {}
        }
        prev_dot = matches!(token, Token::Punct(b'.'));
    }

    specifiers
}

fn match_new_url(tokens: &[Token], index: usize) -> Option<Specifier> {
    let is_ident = |offset: usize, expected: &str| matches!(tokens.get(index + offset), Some(Token::Ident(word)) if word == expected);
    let is_punct = |offset: usize, expected: u8| matches!(tokens.get(index + offset), Some(Token::Punct(byte)) if *byte == expected);
    if !is_ident(1, "URL") || !is_punct(2, b'(') {
        return None;
    }
    let Token::Str(path, line) = tokens.get(index + 3)? else {
        return None;
    };
    if !is_punct(4, b',')
        || !is_ident(5, "import")
        || !is_punct(6, b'.')
        || !is_ident(7, "meta")
        || !is_punct(8, b'.')
        || !is_ident(9, "url")
    {
        return None;
    }
    let closed = is_punct(10, b')') || (is_punct(10, b',') && is_punct(11, b')'));
    closed.then(|| Specifier {
        path: path.clone(),
        line: *line,
    })
}

pub(super) fn scan_css(source: &str) -> Vec<Specifier> {
    let mut cursor = Cursor::new(source);
    let mut specifiers = Vec::new();
    while let Some(byte) = cursor.peek() {
        if byte == b'/' && cursor.peek_next() == Some(b'*') {
            cursor.bump();
            cursor.bump();
            cursor.skip_block_comment();
            continue;
        }
        if byte == b'\'' || byte == b'"' {
            cursor.bump();
            cursor.read_quoted(byte);
            continue;
        }
        if byte != b'@' {
            cursor.bump();
            continue;
        }
        cursor.bump();
        let keyword = cursor.read_ident();
        if !keyword.eq_ignore_ascii_case("import") {
            continue;
        }
        skip_css_ws_and_comments(&mut cursor);
        if let Some(spec) = read_css_import_target(&mut cursor) {
            specifiers.push(spec);
        }
    }
    specifiers
}

fn skip_css_ws_and_comments(cursor: &mut Cursor<'_>) {
    while let Some(byte) = cursor.peek() {
        if byte.is_ascii_whitespace() {
            cursor.bump();
        } else if byte == b'/' && cursor.peek_next() == Some(b'*') {
            cursor.bump();
            cursor.bump();
            cursor.skip_block_comment();
        } else {
            break;
        }
    }
}

fn read_css_import_target(cursor: &mut Cursor<'_>) -> Option<Specifier> {
    let byte = cursor.peek()?;
    if byte == b'\'' || byte == b'"' {
        let line = cursor.line;
        cursor.bump();
        return Some(Specifier {
            path: cursor.read_quoted(byte),
            line,
        });
    }
    if is_ident_start(byte) {
        let func = cursor.read_ident();
        if !func.eq_ignore_ascii_case("url") || cursor.peek() != Some(b'(') {
            return None;
        }
        cursor.bump();
        skip_css_ws_and_comments(cursor);
        let next = cursor.peek()?;
        let line = cursor.line;
        if next == b'\'' || next == b'"' {
            cursor.bump();
            return Some(Specifier {
                path: cursor.read_quoted(next),
                line,
            });
        }
        let start = cursor.pos;
        while let Some(ch) = cursor.peek() {
            if ch == b')' || ch.is_ascii_whitespace() {
                break;
            }
            cursor.bump();
        }
        let path = cursor
            .source
            .get(start..cursor.pos)
            .unwrap_or("")
            .to_owned();
        if !path.is_empty() {
            return Some(Specifier { path, line });
        }
    }
    None
}
