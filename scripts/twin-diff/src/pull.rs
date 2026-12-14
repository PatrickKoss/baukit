//! `baukit_sync::horizon` against `@baukit/sync-client` `checkPassCursor` and `pagePassHorizon`.
//!
//! Fixtures use the format of `fixtures/sync/pull-pass-v1.json`.

use baukit_sync::{
    hlc::MAX_ENCODED_TIMESTAMP,
    horizon::{CursorPosition, PullCursorError, check_pass_position, page_pass_horizon_at},
};
use baukit_test::DifferentialRng;
use serde_json::{Value, json};

use crate::{Twin, array, between, integer, pick, smaller, string};

const SMALL: i64 = 50;
const EDGES: [i64; 5] = [-MAX_ENCODED_TIMESTAMP, -1, 0, 1, MAX_ENCODED_TIMESTAMP];

/// One call of a pull-window rule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Window {
    /// `check_pass_position`.
    Cursor {
        /// Requested cursor.
        cursor: i64,
        /// Whether higher ids of the cursor's revision are still to come.
        within: bool,
        /// The owner's purge horizon.
        horizon: i64,
        /// Horizon of the pass's previous page.
        pass: Option<i64>,
    },
    /// `page_pass_horizon_at`.
    Page {
        /// Next cursor of the page.
        next: i64,
        /// Whether higher ids of the cursor's revision are still to come.
        within: bool,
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

const fn position(revision: i64, within: bool) -> CursorPosition {
    if within {
        CursorPosition::WithinRevision(revision)
    } else {
        CursorPosition::AfterRevision(revision)
    }
}

fn verdict(cursor: CursorPosition, horizon: i64, pass: Option<i64>) -> &'static str {
    match check_pass_position(cursor, horizon, pass) {
        Ok(()) => "accept",
        Err(PullCursorError::Negative) => "negative",
        Err(_) => "resync_required",
    }
}

fn within(vector: &Value) -> Result<bool, String> {
    vector.get("withinRevision").map_or(Ok(false), |value| {
        value
            .as_bool()
            .ok_or_else(|| "withinRevision must be a boolean".to_owned())
    })
}

fn input(window: Window) -> Value {
    match window {
        Window::Cursor {
            cursor,
            within,
            horizon,
            pass,
        } => json!({
            "cursor": cursor,
            "withinRevision": within,
            "horizonRevision": horizon,
            "passHorizonRevision": pass,
        }),
        Window::Page {
            next,
            within,
            horizon,
        } => json!({
            "nextRevision": next,
            "withinRevision": within,
            "horizonRevision": horizon,
        }),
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
                within: rng.chance(1, 2),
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
            within: rng.chance(1, 2),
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
                within,
                horizon,
                pass,
            } => json!(verdict(position(cursor, within), horizon, pass)),
            Window::Page {
                next,
                within,
                horizon,
            } => json!(page_pass_horizon_at(position(next, within), horizon)),
        }
    }

    fn shrink(window: &Window) -> Vec<Window> {
        match *window {
            Window::Cursor {
                cursor,
                within,
                horizon,
                pass,
            } => {
                let mut candidates: Vec<Window> = smaller(cursor)
                    .into_iter()
                    .map(|cursor| Window::Cursor {
                        cursor,
                        within,
                        horizon,
                        pass,
                    })
                    .collect();
                candidates.extend(smaller(horizon).into_iter().map(|horizon| Window::Cursor {
                    cursor,
                    within,
                    horizon,
                    pass,
                }));
                if let Some(value) = pass {
                    candidates.extend(smaller(value).into_iter().map(|value| Window::Cursor {
                        cursor,
                        within,
                        horizon,
                        pass: Some(value),
                    }));
                }
                if within {
                    candidates.push(Window::Cursor {
                        cursor,
                        within: false,
                        horizon,
                        pass,
                    });
                }
                candidates
            }
            Window::Page {
                next,
                within,
                horizon,
            } => {
                let page = |next, within, horizon| Window::Page {
                    next,
                    within,
                    horizon,
                };
                smaller(next)
                    .into_iter()
                    .map(|next| page(next, within, horizon))
                    .chain(
                        smaller(horizon)
                            .into_iter()
                            .map(|horizon| page(next, within, horizon)),
                    )
                    .chain(within.then(|| page(next, false, horizon)))
                    .collect()
            }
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
                within: within(vector)?,
                horizon: integer(vector, "horizonRevision")?,
                pass,
            };
            cases.push((window, json!(string(vector, "verdict")?)));
        }
        for vector in array(document, "pages")? {
            let window = Window::Page {
                next: integer(vector, "nextRevision")?,
                within: within(vector)?,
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
