//! The statement analyzer: classifies SQL text by what it does.
//!
//! Read-Only Profile enforcement (and, later, the destructive-SQL guard)
//! asks this module whether a statement only reads data. The analyzer is a
//! lexer, not a parser: it sees keywords and parentheses outside comments,
//! string literals, quoted identifiers and dollar-quoted bodies. When in
//! doubt it errs toward the more dangerous kind.

/// What a statement does to the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StatementKind {
    /// Anything else: SET, PREPARE, LISTEN, empty input.
    Other,
    /// Transaction control: BEGIN, COMMIT, ROLLBACK, SAVEPOINT, ...
    Transaction,
    /// Reads data only: SELECT, VALUES, TABLE, SHOW, EXPLAIN (without ANALYZE).
    Query,
    /// Modifies rows: INSERT, UPDATE, DELETE, MERGE, COPY; also DO and CALL,
    /// which run arbitrary code.
    Dml,
    /// Modifies schema, privileges or whole tables: CREATE, ALTER, DROP,
    /// TRUNCATE, SELECT INTO, ...
    Ddl,
}

impl StatementKind {
    /// Whether a statement of this kind changes data or schema.
    pub fn modifies_data(self) -> bool {
        matches!(self, StatementKind::Dml | StatementKind::Ddl)
    }
}

/// Classify one SQL statement.
pub fn classify(sql: &str) -> StatementKind {
    let tokens = tokenize(sql);
    let kind = statements(&tokens)
        .next()
        .map_or(StatementKind::Other, classify_tokens);
    kind
}

/// Whether `sql` is a read-only query PostgreSQL accepts in `DECLARE ...
/// CURSOR FOR`, so its rows can be fetched a window at a time.
pub(crate) fn is_cursor_query(sql: &str) -> bool {
    let tokens = tokenize(sql);
    let first = statements(&tokens).next().unwrap_or(&[]);
    matches!(leading(first).first(), Some(Token::Word(w)) if matches!(w.as_str(), "SELECT" | "WITH" | "VALUES" | "TABLE"))
        && classify_tokens(first) == StatementKind::Query
}

/// How many statements `sql` holds: non-empty runs between top-level
/// semicolons. Semicolons inside literals, quoted identifiers, comments and
/// dollar-quoted bodies don't count. Text that is only comments holds none.
pub fn statement_count(sql: &str) -> usize {
    statements(&tokenize(sql)).count()
}

/// The non-empty statements in a token stream.
fn statements(tokens: &[Token]) -> impl Iterator<Item = &[Token]> {
    tokens
        .split(|t| *t == Token::Semicolon)
        .filter(|statement| !statement.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// A keyword or bare identifier, uppercased.
    Word(String),
    Open,
    Close,
    /// A top-level statement separator.
    Semicolon,
}

/// The tokens from the first word on, past any opening parentheses.
fn leading(tokens: &[Token]) -> &[Token] {
    let start = tokens
        .iter()
        .position(|t| *t != Token::Open)
        .unwrap_or(tokens.len());
    &tokens[start..]
}

fn classify_tokens(tokens: &[Token]) -> StatementKind {
    let rest = leading(tokens);
    let Some(Token::Word(first)) = rest.first() else {
        return StatementKind::Other;
    };
    match first.as_str() {
        "WITH" => classify_with(&rest[1..]),
        "EXPLAIN" => classify_explain(&rest[1..]),
        "SELECT" if has_top_level_word(rest, "INTO") => StatementKind::Ddl,
        "PREPARE" if rest.get(1) == Some(&Token::Word("TRANSACTION".into())) => {
            StatementKind::Transaction
        }
        keyword => kind_of_keyword(keyword),
    }
}

/// A CTE statement is as dangerous as the strongest statement it holds:
/// each CTE body (the word after an opening parenthesis) and the main
/// statement at depth 0. A top-level INTO that belongs to no INSERT or
/// MERGE is SELECT INTO, which creates a table.
fn classify_with(tokens: &[Token]) -> StatementKind {
    let mut kind = StatementKind::Query;
    let (mut select_into, mut inserts) = (false, false);
    let mut depth = 0usize;
    let mut after_open = false;
    for token in tokens {
        match token {
            Token::Open => {
                depth += 1;
                after_open = true;
                continue;
            }
            Token::Close => depth = depth.saturating_sub(1),
            Token::Word(word) if after_open || depth == 0 => {
                if depth == 0 {
                    select_into |= word == "INTO";
                    inserts |= word == "INSERT" || word == "MERGE";
                }
                let word_kind = kind_of_keyword(word);
                if word_kind != StatementKind::Other {
                    kind = kind.max(word_kind);
                }
            }
            Token::Word(_) | Token::Semicolon => {}
        }
        after_open = false;
    }
    if select_into && !inserts {
        kind = kind.max(StatementKind::Ddl);
    }
    kind
}

/// Plain EXPLAIN only plans; EXPLAIN ANALYZE executes the statement.
fn classify_explain(tokens: &[Token]) -> StatementKind {
    let mut analyze = false;
    let mut rest = tokens;
    if rest.first() == Some(&Token::Open) {
        let close = rest
            .iter()
            .position(|t| *t == Token::Close)
            .unwrap_or(rest.len() - 1);
        let options = &rest[1..close];
        analyze = options.iter().enumerate().any(|(i, t)| {
            *t == Token::Word("ANALYZE".into())
                && !matches!(options.get(i + 1), Some(Token::Word(v)) if v == "FALSE" || v == "OFF")
        });
        rest = &rest[close + 1..];
    }
    while let Some(Token::Word(word)) = rest.first() {
        match word.as_str() {
            "ANALYZE" | "ANALYSE" => analyze = true,
            "VERBOSE" => {}
            _ => break,
        }
        rest = &rest[1..];
    }
    if analyze {
        classify_tokens(rest).max(StatementKind::Query)
    } else {
        StatementKind::Query
    }
}

fn has_top_level_word(tokens: &[Token], needle: &str) -> bool {
    let mut depth = 0usize;
    tokens.iter().any(|t| match t {
        Token::Open => {
            depth += 1;
            false
        }
        Token::Close => {
            depth = depth.saturating_sub(1);
            false
        }
        Token::Word(word) => depth == 0 && word == needle,
        Token::Semicolon => false,
    })
}

fn kind_of_keyword(keyword: &str) -> StatementKind {
    match keyword {
        "BEGIN" | "START" | "COMMIT" | "END" | "ROLLBACK" | "ABORT" | "SAVEPOINT" | "RELEASE" => {
            StatementKind::Transaction
        }
        "SELECT" | "VALUES" | "TABLE" | "SHOW" | "EXPLAIN" => StatementKind::Query,
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "COPY" | "DO" | "CALL" => StatementKind::Dml,
        "CREATE" | "ALTER" | "DROP" | "TRUNCATE" | "GRANT" | "REVOKE" | "COMMENT" | "REINDEX"
        | "CLUSTER" | "VACUUM" | "REFRESH" | "SECURITY" | "IMPORT" => StatementKind::Ddl,
        _ => StatementKind::Other,
    }
}

/// Split SQL into words and parentheses, skipping comments, string
/// literals, quoted identifiers, dollar-quoted bodies, numbers and
/// punctuation.
fn tokenize(sql: &str) -> Vec<Token> {
    let chars: Vec<char> = sql.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            '-' if next == Some('-') => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '/' if next == Some('*') => i = skip_block_comment(&chars, i),
            '\'' => i = skip_quoted(&chars, i, '\'', false),
            '"' => i = skip_quoted(&chars, i, '"', false),
            '$' => i = skip_dollar(&chars, i),
            '(' => {
                tokens.push(Token::Open);
                i += 1;
            }
            ')' => {
                tokens.push(Token::Close);
                i += 1;
            }
            ';' => {
                tokens.push(Token::Semicolon);
                i += 1;
            }
            c if c.is_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len()
                    && (chars[i].is_alphanumeric() || matches!(chars[i], '_' | '$'))
                {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect::<String>().to_uppercase();
                if word == "E" && chars.get(i) == Some(&'\'') {
                    // E'...' escape string: backslash escapes apply.
                    i = skip_quoted(&chars, i, '\'', true);
                } else {
                    tokens.push(Token::Word(word));
                }
            }
            c if c.is_ascii_digit() => {
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '.') {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    tokens
}

/// Skip a `/* ... */` comment, which PostgreSQL allows to nest.
fn skip_block_comment(chars: &[char], mut i: usize) -> usize {
    let mut depth = 0usize;
    while i < chars.len() {
        if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
            depth += 1;
            i += 2;
        } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return i;
            }
        } else {
            i += 1;
        }
    }
    i
}

/// Skip a quoted run starting at `i`; a doubled quote is an escaped quote.
fn skip_quoted(chars: &[char], mut i: usize, quote: char, backslash_escapes: bool) -> usize {
    i += 1;
    while i < chars.len() {
        if backslash_escapes && chars[i] == '\\' {
            i += 2;
        } else if chars[i] == quote {
            if chars.get(i + 1) == Some(&quote) {
                i += 2;
            } else {
                return i + 1;
            }
        } else {
            i += 1;
        }
    }
    i
}

/// Skip `$tag$ ... $tag$`; a `$` that doesn't open a dollar quote (such as
/// the `$1` parameter) is skipped alone.
fn skip_dollar(chars: &[char], i: usize) -> usize {
    let mut j = i + 1;
    while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
        j += 1;
    }
    let is_tag =
        chars.get(j) == Some(&'$') && !chars.get(i + 1).is_some_and(|c| c.is_ascii_digit());
    if !is_tag {
        return i + 1;
    }
    let tag = &chars[i..=j];
    let mut k = j + 1;
    while k + tag.len() <= chars.len() {
        if chars[k..k + tag.len()] == *tag {
            return k + tag.len();
        }
        k += 1;
    }
    chars.len()
}
