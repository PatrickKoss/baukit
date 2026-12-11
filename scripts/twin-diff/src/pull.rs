//! `baukit_sync::horizon` against `@baukit/sync-client` `checkPassCursor` and `pagePassHorizon`.
//!
//! Fixtures use the format of `fixtures/sync/pull-pass-v1.json`.

use baukit_sync::{
    hlc::MAX_ENCODED_TIMESTAMP,
    horizon::{PullCursorError, check_pass_cursor, page_pass_horizon},
};
use baukit_test::DifferentialRng;
use serde_json::{Value, json};

use crate::{Twin, array, between, integer, pick, smaller, string};

const SMALL: i64 = 50;
const EDGES: [i64; 5] = [-MAX_ENCODED_TIMESTAMP, -1, 0, 1, MAX_ENCODED_TIMESTAMP];

/// One call of a pull-window rule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Window {
    /// `check_pass_cursor`.
    Cursor {
        /// Requested cursor.
        cursor: i64,
        /// The owner's purge horizon.
        horizon: i64,
        /// Horizon of the pass's previous page.
        pass: Option<i64>,
    },
    /// `page_pass_horizon`.
    Page {
        /// Next cursor of the page.
        next: i64,
        /// The owner's purge horizon.
        horizon: i64,
    },
}

/// The pull window twin.
pub struct PullWindow;

fn number(rng: &mut DifferentialRng) -> i64 {
    match rng.below(8) {
        0 => pick(rng, &EDGES),
        1 => between(rng, -MAX_ENCODED_TIMESTAMP, MAX_ENCODED_TIMESTAMP),
        _ => between(rng, -2, SMALL),
    }
}

fn verdict(cursor: i64, horizon: i64, pass: Option<i64>) -> &'static str {
    match check_pass_cursor(cursor, horizon, pass) {
        Ok(()) => "accept",
        Err(PullCursorError::Negative) => "negative",
        Err(_) => "resync_required",
    }
}

fn input(window: Window) -> Value {
    match window {
        Window::Cursor {
            cursor,
            horizon,
            pass,
        } => json!({
            "cursor": cursor,
            "horizonRevision": horizon,
            "passHorizonRevision": pass,
        }),
        Window::Page { next, horizon } => {
            json!({ "nextRevision": next, "horizonRevision": horizon })
        }
    }
}

impl Twin for PullWindow {
    type Case = Window;

    const NAME: &'static str = "pull";
    const REGRESSIONS: &'static str = "fixtures/sync/regressions";

    fn generate(rng: &mut DifferentialRng) -> Window {
        let horizon = number(rng);
        if rng.chance(1, 3) {
            return Window::Page {
                next: number(rng),
                horizon,
            };
        }
        let pass = match rng.below(3) {
            0 => None,
            1 => Some(horizon),
            _ => Some(number(rng)),
        };
        Window::Cursor {
            cursor: number(rng),
            horizon,
            pass,
        }
    }

    fn input(window: &Window) -> Value {
        input(*window)
    }

    fn expected(window: &Window) -> Value {
        match *window {
            Window::Cursor {
                cursor,
                horizon,
                pass,
            } => json!(verdict(cursor, horizon, pass)),
            Window::Page { next, horizon } => json!(page_pass_horizon(next, horizon)),
        }
    }

    fn shrink(window: &Window) -> Vec<Window> {
        match *window {
            Window::Cursor {
                cursor,
                horizon,
                pass,
            } => {
                let mut candidates: Vec<Window> = smaller(cursor)
                    .into_iter()
                    .map(|cursor| Window::Cursor {
                        cursor,
                        horizon,
                        pass,
                    })
                    .collect();
                candidates.extend(smaller(horizon).into_iter().map(|horizon| Window::Cursor {
                    cursor,
                    horizon,
                    pass,
                }));
                if let Some(value) = pass {
                    candidates.extend(smaller(value).into_iter().map(|value| Window::Cursor {
                        cursor,
                        horizon,
                        pass: Some(value),
                    }));
                }
                candidates
            }
            Window::Page { next, horizon } => smaller(next)
                .into_iter()
                .map(|next| Window::Page { next, horizon })
                .chain(
                    smaller(horizon)
                        .into_iter()
                        .map(|horizon| Window::Page { next, horizon }),
                )
                .collect(),
        }
    }

    fn document(window: &Window, name: &str) -> Value {
        let mut vector = input(*window);
        let (field, list) = match window {
            Window::Cursor { .. } => ("verdict", "cursors"),
            Window::Page { .. } => ("passHorizonRevision", "pages"),
        };
        if let Some(fields) = vector.as_object_mut() {
            fields.insert("name".to_owned(), json!(name));
            fields.insert(field.to_owned(), Self::expected(window));
        }
        let (cursors, pages) = if list == "cursors" {
            (vec![vector], Vec::new())
        } else {
            (Vec::new(), vec![vector])
        };
        json!({
            "description": "A pull-window case on which baukit-sync and @baukit/sync-client disagreed, written by scripts/twin-diff.",
            "cursors": cursors,
            "pages": pages,
        })
    }

    fn cases(document: &Value) -> Result<Vec<(Window, Value)>, String> {
        let mut cases = Vec::new();
        for vector in array(document, "cursors")? {
            let pass = match vector.get("passHorizonRevision") {
                Some(Value::Null) => None,
                _ => Some(integer(vector, "passHorizonRevision")?),
            };
            let window = Window::Cursor {
                cursor: integer(vector, "cursor")?,
                horizon: integer(vector, "horizonRevision")?,
                pass,
            };
            cases.push((window, json!(string(vector, "verdict")?)));
        }
        for vector in array(document, "pages")? {
            let window = Window::Page {
                next: integer(vector, "nextRevision")?,
                horizon: integer(vector, "horizonRevision")?,
            };
            let recorded = vector
                .get("passHorizonRevision")
                .cloned()
                .ok_or("page needs passHorizonRevision")?;
            cases.push((window, recorded));
        }
        Ok(cases)
    }
}
