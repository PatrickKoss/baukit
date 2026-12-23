//! Reads the writes of a SQL text: which table, which columns it sets, and which of the shapes
//! that make a table a protocol it has.

use std::{collections::BTreeSet, sync::LazyLock};

use regex::Regex;

type Pattern = LazyLock<Result<Regex, regex::Error>>;

static TOKEN: Pattern = LazyLock::new(|| {
    Regex::new(
        r#"(?s)(?P<skip>\s+|--[^\n]*|/\*.*?\*/)|(?P<text>'(?:[^']|'')*')|"(?P<quoted>[^"]*)"|(?P<parameter>\$\d+)|(?P<word>[\p{L}_][\p{L}\p{N}_$]*)|(?P<symbol><=|>=|<>|!=|::|.)"#,
    )
});
static LEASE_COLUMN: Pattern = LazyLock::new(|| {
    Regex::new(
        r"^(?:\w+_)?(?:lease(?:_\w+)?|locked_(?:until|by)|claimed_(?:until|by)|claim_(?:token|expires_at)|reserved_(?:at|until)|visible_at)$",
    )
});
static DUE_COLUMN: Pattern =
    LazyLock::new(|| Regex::new(r"^(?:due_at|next_\w+_at|run_after|attempts?|attempt_count)$"));
static REVISION_COLUMN: Pattern =
    LazyLock::new(|| Regex::new(r"^(?:\w+_)?(?:revision|rev|version|seq|sequence)$"));

const DEFAULT_SCHEMA: &str = "public";
/// Words before `UPDATE` that make it a lock, a conflict action or a trigger event.
const NOT_A_STATEMENT: [&str; 7] = ["for", "key", "do", "on", "or", "before", "after"];
const AFTER_SET: [&str; 3] = ["from", "where", "returning"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Shape {
    /// An `UPDATE` sets a lease column.
    Lease,
    /// A `SKIP LOCKED` claim moves a due time or an attempt count.
    Claim,
    /// An upsert only stores a row with a higher revision.
    Monotonic,
}

/// One `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `TRUNCATE` or `COPY .. FROM`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Write {
    pub table: String,
    pub shapes: BTreeSet<Shape>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// A keyword or a name, in lower case unless it was quoted.
    Word(String),
    Parameter,
    Text,
    Symbol(String),
}

struct Placed {
    token: Token,
    depth: usize,
}

/// Every write in `sql`, which may hold several statements. `lease_columns` adds to the built-in
/// names.
pub fn writes(sql: &str, lease_columns: &[String]) -> Result<Vec<Write>, regex::Error> {
    let reader = Reader {
        lease: compiled(&LEASE_COLUMN)?,
        due: compiled(&DUE_COLUMN)?,
        revision: compiled(&REVISION_COLUMN)?,
        lease_columns,
    };
    let tokens = tokens(sql, compiled(&TOKEN)?);
    Ok(tokens
        .split(|placed| placed.depth == 0 && placed.token.is(";"))
        .flat_map(|statement| reader.statement(statement))
        .collect())
}

fn compiled(pattern: &'static Pattern) -> Result<&'static Regex, regex::Error> {
    pattern.as_ref().map_err(Clone::clone)
}

impl Token {
    fn is(&self, expected: &str) -> bool {
        matches!(self, Self::Word(text) | Self::Symbol(text) if text == expected)
    }

    fn word(&self) -> Option<&str> {
        match self {
            Self::Word(word) => Some(word),
            _ => None,
        }
    }
}

fn tokens(sql: &str, pattern: &Regex) -> Vec<Placed> {
    let mut depth = 0_usize;
    let mut found = Vec::new();
    for captures in pattern.captures_iter(sql) {
        let token = if captures.name("skip").is_some() {
            continue;
        } else if captures.name("text").is_some() {
            Token::Text
        } else if captures.name("parameter").is_some() {
            Token::Parameter
        } else if let Some(name) = captures.name("quoted") {
            Token::Word(name.as_str().to_owned())
        } else if let Some(word) = captures.name("word") {
            Token::Word(word.as_str().to_lowercase())
        } else {
            Token::Symbol(captures["symbol"].to_owned())
        };
        if token.is(")") {
            depth = depth.saturating_sub(1);
        }
        let opens = token.is("(");
        found.push(Placed { token, depth });
        depth += usize::from(opens);
    }
    found
}

struct Reader<'a> {
    lease: &'static Regex,
    due: &'static Regex,
    revision: &'static Regex,
    lease_columns: &'a [String],
}

impl Reader<'_> {
    fn statement(&self, tokens: &[Placed]) -> Vec<Write> {
        let skips_locked = tokens
            .windows(2)
            .any(|pair| follows(pair, &["skip", "locked"]));
        (0..tokens.len())
            .filter_map(|start| {
                let before = start.checked_sub(1).and_then(|index| tokens.get(index));
                self.write(before, tokens.get(start..)?, skips_locked)
            })
            .collect()
    }

    /// The write whose first keyword is the first of `tokens`.
    fn write(
        &self,
        before: Option<&Placed>,
        tokens: &[Placed],
        skips_locked: bool,
    ) -> Option<Write> {
        let tokens = same_scope(tokens);
        let keyword = tokens.first()?.token.word()?;
        match keyword {
            "update" => {
                let is_statement = !before
                    .and_then(|placed| placed.token.word())
                    .is_some_and(|word| NOT_A_STATEMENT.contains(&word));
                let (table, rest) = table(tokens.get(1..)?)?;
                let assignments = after_update_target(rest).filter(|_| is_statement)?;
                Some(Write {
                    table,
                    shapes: self.update_shapes(assignments, skips_locked),
                })
            }
            "insert" | "merge" if follows(tokens.get(1..)?, &["into"]) => {
                let (table, rest) = table(tokens.get(2..)?)?;
                Some(Write {
                    table,
                    shapes: self.upsert_shapes(rest),
                })
            }
            "delete" if follows(tokens.get(1..)?, &["from"]) => plain(tokens.get(2..)?),
            "truncate" if follows(tokens.get(1..)?, &["table"]) => plain(tokens.get(2..)?),
            "truncate" => plain(tokens.get(1..)?),
            "copy" => {
                let (table, rest) = table(tokens.get(1..)?)?;
                let after_columns = rest.iter().find(|placed| {
                    placed.depth == tokens.first().map_or(0, |first| first.depth)
                        && !placed.token.is("(")
                        && !placed.token.is(")")
                })?;
                after_columns.token.is("from").then(|| Write {
                    table,
                    shapes: BTreeSet::new(),
                })
            }
            _ => None,
        }
    }

    fn update_shapes(&self, assignments: &[Placed], skips_locked: bool) -> BTreeSet<Shape> {
        let columns = assigned_columns(assignments);
        let is_lease = columns.iter().any(|column| self.is_lease_column(column));
        let is_claim = skips_locked && columns.iter().any(|column| self.due.is_match(column));
        [(is_lease, Shape::Lease), (is_claim, Shape::Claim)]
            .into_iter()
            .filter_map(|(holds, shape)| holds.then_some(shape))
            .collect()
    }

    fn upsert_shapes(&self, tokens: &[Placed]) -> BTreeSet<Shape> {
        let Some(start) = tokens
            .windows(3)
            .position(|words| follows(words, &["do", "update", "set"]))
        else {
            return BTreeSet::new();
        };
        let assignments = tokens.get(start + 3..).unwrap_or_default();
        let mut shapes = self.update_shapes(assignments, false);
        let depth = assignments.first().map_or(0, |first| first.depth);
        let condition = assignments
            .iter()
            .position(|placed| placed.depth == depth && placed.token.is("where"))
            .and_then(|index| assignments.get(index + 1..))
            .unwrap_or_default();
        if self.compares_revision(condition) {
            shapes.insert(Shape::Monotonic);
        }
        shapes
    }

    fn is_lease_column(&self, column: &str) -> bool {
        self.lease.is_match(column)
            || self
                .lease_columns
                .iter()
                .any(|extra| extra.eq_ignore_ascii_case(column))
    }

    /// Whether an order comparison has a revision column of `EXCLUDED` on one side, or a revision
    /// column on one side and a parameter on the other.
    fn compares_revision(&self, condition: &[Placed]) -> bool {
        (0..condition.len()).any(|index| {
            let is_order = condition.get(index).is_some_and(|placed| {
                ["<", "<=", ">", ">="]
                    .iter()
                    .any(|operator| placed.token.is(operator))
            });
            if !is_order {
                return false;
            }
            let left = operand_before(condition.get(..index).unwrap_or_default());
            let right = operand_after(condition.get(index + 1..).unwrap_or_default());
            let is_revision =
                |operand: &Operand| matches!(operand, Operand::Column { name, .. } if self.revision.is_match(name));
            let is_new = |operand: &Operand| {
                matches!(operand, Operand::Column { is_excluded: true, .. }) && is_revision(operand)
            };
            is_new(&left)
                || is_new(&right)
                || (is_revision(&left) && right == Operand::Parameter)
                || (is_revision(&right) && left == Operand::Parameter)
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Operand {
    Column { name: String, is_excluded: bool },
    Parameter,
    Other,
}

fn operand_before(tokens: &[Placed]) -> Operand {
    let mut tokens = tokens;
    while let [rest @ .., cast, _] = tokens
        && cast.token.is("::")
    {
        tokens = rest;
    }
    match tokens {
        [.., table, dot, column] if dot.token.is(".") => column_operand(column, Some(table)),
        [.., last] => column_operand(last, None),
        [] => Operand::Other,
    }
}

fn operand_after(tokens: &[Placed]) -> Operand {
    let start = tokens
        .iter()
        .position(|placed| !placed.token.is("("))
        .unwrap_or_default();
    match tokens.get(start..).unwrap_or_default() {
        [table, dot, column, ..] if dot.token.is(".") => column_operand(column, Some(table)),
        [first, ..] => column_operand(first, None),
        [] => Operand::Other,
    }
}

fn column_operand(column: &Placed, table: Option<&Placed>) -> Operand {
    match &column.token {
        Token::Word(name) => Operand::Column {
            name: name.clone(),
            is_excluded: table.is_some_and(|table| table.token.is("excluded")),
        },
        Token::Parameter => Operand::Parameter,
        Token::Text | Token::Symbol(_) => Operand::Other,
    }
}

/// The tokens up to the `)` that closes the bracket around the first one.
fn same_scope(tokens: &[Placed]) -> &[Placed] {
    let depth = tokens.first().map_or(0, |first| first.depth);
    let end = tokens
        .iter()
        .position(|placed| placed.depth < depth)
        .unwrap_or(tokens.len());
    tokens.get(..end).unwrap_or_default()
}

fn follows(tokens: &[Placed], words: &[&str]) -> bool {
    words.iter().enumerate().all(|(index, word)| {
        tokens
            .get(index)
            .is_some_and(|placed| placed.token.is(word))
    })
}

fn plain(tokens: &[Placed]) -> Option<Write> {
    let (table, _) = table(tokens)?;
    Some(Write {
        table,
        shapes: BTreeSet::new(),
    })
}

/// The table name at the start and the tokens after it. A name built from a placeholder is none.
fn table(tokens: &[Placed]) -> Option<(String, &[Placed])> {
    let tokens = match tokens {
        [only, rest @ ..] if only.token.is("only") => rest,
        all => all,
    };
    match tokens {
        [schema, dot, name, rest @ ..] if dot.token.is(".") => {
            let (schema, name) = (schema.token.word()?, name.token.word()?);
            let shown = if schema == DEFAULT_SCHEMA {
                name.to_owned()
            } else {
                format!("{schema}.{name}")
            };
            Some((shown, rest))
        }
        [name, rest @ ..] => Some((name.token.word()?.to_owned(), rest)),
        [] => None,
    }
}

/// The tokens after `SET`, behind an optional `*` and alias.
fn after_update_target(tokens: &[Placed]) -> Option<&[Placed]> {
    const LONGEST_ALIAS: usize = 3;
    let set = tokens
        .iter()
        .take(LONGEST_ALIAS + 1)
        .position(|placed| placed.token.is("set"))?;
    tokens.get(set + 1..)
}

/// The columns on the left of each `=` in `a = 1, t.b = 2, (c, d) = (3, 4)`.
fn assigned_columns(assignments: &[Placed]) -> Vec<&str> {
    let depth = assignments.first().map_or(0, |first| first.depth);
    let end = assignments
        .iter()
        .position(|placed| {
            placed.depth < depth
                || (placed.depth == depth && AFTER_SET.iter().any(|word| placed.token.is(word)))
        })
        .unwrap_or(assignments.len());
    assignments
        .get(..end)
        .unwrap_or_default()
        .split(|placed| placed.depth == depth && placed.token.is(","))
        .flat_map(|assignment| {
            let target = assignment
                .iter()
                .position(|placed| placed.token.is("="))
                .unwrap_or_default();
            let target = assignment.get(..target).unwrap_or_default();
            target
                .iter()
                .enumerate()
                .filter(|(index, _)| !target.get(index + 1).is_some_and(|next| next.token.is(".")))
                .filter_map(|(_, placed)| placed.token.word())
                .collect::<Vec<_>>()
        })
        .collect()
}
