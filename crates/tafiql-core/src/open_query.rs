//! Opening an editor statement for the Result Grid (M1 spec, "Editor
//! query results").
//!
//! A statement whose ORDER BY is a unique key gets the same Windowed Fetch
//! as an opened table; anything else streams in up to the row cap. The
//! recognizer is deliberately narrow: `SELECT * FROM table ORDER BY key`,
//! nothing more, because only then do the engine's windows return exactly
//! the rows the statement would.

use std::sync::Arc;

use crate::connection::{Connection, QueryError, QueryResult};
use crate::table::{BrowseMode, Sort, SortDirection, TableInfo, TableRef};
use crate::windowed::WindowedTable;

/// What an editor statement opened as.
pub enum Opened {
    /// Rows come in windows as the view scrolls.
    Windowed(WindowedTable),
    /// The statement ran; at most the row cap of its rows are here.
    Rows(QueryResult),
}

/// Run `sql` on `conn`, windowed when it orders a whole table by a unique
/// key, else capped at `row_cap` rows.
pub async fn open_query(
    conn: Arc<dyn Connection>,
    sql: &str,
    row_cap: usize,
) -> Result<Opened, QueryError> {
    if let Some(scan) = table_scan(sql) {
        // A table that can't be described is left for the statement itself
        // to report.
        if let Ok(info) = conn.describe_table(&scan.table).await {
            if let Some(sort) = windowed_sort(&info, &scan.order) {
                let mut table = WindowedTable::from_info(conn, info);
                table.set_sort(sort);
                return Ok(Opened::Windowed(table));
            }
        }
    }
    Ok(Opened::Rows(conn.run(sql, row_cap).await?))
}

/// One ORDER BY item.
#[derive(Debug, PartialEq, Eq)]
struct OrderItem {
    column: String,
    direction: SortDirection,
    nulls_last: bool,
}

/// `SELECT * FROM table ORDER BY items`.
#[derive(Debug, PartialEq, Eq)]
struct TableScan {
    table: TableRef,
    order: Vec<OrderItem>,
}

/// The sort under which the engine's windows match `order` exactly
/// (`Some(None)`: the primary key ascending), if there is one.
fn windowed_sort(info: &TableInfo, order: &[OrderItem]) -> Option<Option<Sort>> {
    if info.browse_mode() != BrowseMode::Keyset {
        return None;
    }
    let column = |name: &str| info.columns.iter().position(|c| c.name == name);
    let lead = order.first()?;
    // The engine orders by the primary key ascending, or by one column in
    // either direction followed by the primary key in the same direction.
    let candidates = [
        None,
        column(&lead.column).map(|column| Sort {
            column,
            direction: lead.direction,
        }),
    ];
    candidates.into_iter().find(|&sort| {
        let key = info.key_columns(sort);
        let direction = sort.map_or(SortDirection::Ascending, |s| s.direction);
        let same_order = key.len() == order.len()
            && key.iter().zip(order).all(|(&col, item)| {
                column(&item.column) == Some(col) && item.direction == direction
            });
        // A sort column may hold NULLs, which the engine puts last.
        let nullable_lead = key.len() > info.primary_key.len();
        same_order && (!nullable_lead || lead.nulls_last)
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// A bare word, lowercased, as PostgreSQL folds it.
    Word(String),
    /// A double-quoted identifier, exactly as written.
    Quoted(String),
    Star,
    Dot,
    Comma,
}

/// Recognize `SELECT * FROM [schema.]table ORDER BY items [;]`, with
/// comments anywhere. An unqualified table is left
/// for the connection to find through its search path.
fn table_scan(sql: &str) -> Option<TableScan> {
    let tokens = scan_tokens(sql)?;
    let rest = keyword(&tokens, "select")?;
    let rest = match rest {
        [Token::Star, tail @ ..] => tail,
        _ => return None,
    };
    let rest = keyword(rest, "from")?;
    let (first, mut rest) = ident(rest)?;
    let table = match rest {
        [Token::Dot, tail @ ..] => {
            let (name, after) = ident(tail)?;
            rest = after;
            TableRef::new(first, name)
        }
        _ => TableRef::unqualified(first),
    };
    let mut rest = keyword(keyword(rest, "order")?, "by")?;
    let mut order = Vec::new();
    loop {
        let (column, after) = ident(rest)?;
        rest = after;
        let mut direction = SortDirection::Ascending;
        if let Some(tail) = keyword(rest, "asc") {
            rest = tail;
        } else if let Some(tail) = keyword(rest, "desc") {
            direction = SortDirection::Descending;
            rest = tail;
        }
        // PostgreSQL's default: NULLs sort as larger than any value.
        let mut nulls_last = direction == SortDirection::Ascending;
        if let Some(tail) = keyword(rest, "nulls") {
            if let Some(tail) = keyword(tail, "last") {
                nulls_last = true;
                rest = tail;
            } else {
                rest = keyword(tail, "first")?;
                nulls_last = false;
            }
        }
        order.push(OrderItem {
            column,
            direction,
            nulls_last,
        });
        match rest {
            [] => break,
            [Token::Comma, tail @ ..] => rest = tail,
            _ => return None,
        }
    }
    Some(TableScan { table, order })
}

/// The tokens after `word`, if they start with it.
fn keyword<'a>(tokens: &'a [Token], word: &str) -> Option<&'a [Token]> {
    match tokens {
        [Token::Word(w), tail @ ..] if w == word => Some(tail),
        _ => None,
    }
}

/// An identifier that is not a reserved word of this grammar.
fn ident(tokens: &[Token]) -> Option<(String, &[Token])> {
    match tokens.first()? {
        Token::Quoted(name) => Some((name.clone(), &tokens[1..])),
        Token::Word(word)
            if !matches!(
                word.as_str(),
                "select"
                    | "from"
                    | "where"
                    | "order"
                    | "by"
                    | "limit"
                    | "offset"
                    | "asc"
                    | "desc"
                    | "nulls"
                    | "join"
                    | "group"
                    | "having"
                    | "union"
                    | "fetch"
                    | "for"
                    | "as"
            ) =>
        {
            Some((word.clone(), &tokens[1..]))
        }
        _ => None,
    }
}

/// Words, quoted identifiers and `* . ,`; `None` for anything else, which
/// puts the statement outside the grammar. One trailing `;` is allowed.
fn scan_tokens(sql: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = sql.trim_end().trim_end_matches(';').chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            c if c.is_whitespace() => i += 1,
            '-' if next == Some('-') => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '/' if next == Some('*') => {
                let mut depth = 0usize;
                while i < chars.len() {
                    if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                        depth += 1;
                        i += 2;
                    } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                        depth -= 1;
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                if depth != 0 {
                    return None;
                }
            }
            '"' => {
                let mut name = String::new();
                i += 1;
                loop {
                    match chars.get(i)? {
                        '"' if chars.get(i + 1) == Some(&'"') => {
                            name.push('"');
                            i += 2;
                        }
                        '"' => {
                            i += 1;
                            break;
                        }
                        &other => {
                            name.push(other);
                            i += 1;
                        }
                    }
                }
                tokens.push(Token::Quoted(name));
            }
            '*' => {
                tokens.push(Token::Star);
                i += 1;
            }
            '.' => {
                tokens.push(Token::Dot);
                i += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            c if c.is_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len()
                    && (chars[i].is_alphanumeric() || matches!(chars[i], '_' | '$'))
                {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                tokens.push(Token::Word(word.to_lowercase()));
            }
            _ => return None,
        }
    }
    Some(tokens)
}
