//! The texts of Keycloak's login and registration pages that the check measures, with the elements
//! around them as `keycloak.v2` 26.8.2 renders them.

/// An element of the page. `classes` is the attribute, with one space between names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    pub tag: &'static str,
    pub id: &'static str,
    pub classes: String,
    /// `data-baukit-theme`.
    pub mode: Option<&'static str>,
}

impl Element {
    pub fn has_class(&self, class: &str) -> bool {
        self.classes.split(' ').any(|own| own == class)
    }
}

/// A text and the elements from `body` down to it.
#[derive(Debug, Clone, Copy)]
pub struct Pair {
    pub name: &'static str,
    pub hover: bool,
    parts: &'static [&'static [&'static str]],
}

const LOGIN: &[&str] = &[
    "body#keycloak-bg",
    "div.pf-v5-c-login",
    "div.pf-v5-c-login__container",
];
const CARD: &[&str] = &["main.pf-v5-c-login__main"];
const BODY: &[&str] = &["div.pf-v5-c-login__main-body"];
const LOGIN_FORM: &[&str] = &[
    "div#kc-form",
    "div#kc-form-wrapper",
    "form#kc-form-login.pf-v5-c-form.pf-v5-u-w-100",
];
const REGISTER_FORM: &[&str] = &["form#kc-register-form.pf-v5-c-form.pf-v5-u-w-100"];
const GROUP: &[&str] = &["div.pf-v5-c-form__group"];
const LABEL: &[&str] = &[
    "div.pf-v5-c-form__group-label.pf-v5-u-pb-xs",
    "label.pf-v5-c-form__label",
];
const HELPER: &[&str] = &[
    "div.pf-v5-c-form__helper-text",
    "div.pf-v5-c-helper-text.pf-v5-u-display-flex.pf-v5-u-justify-content-space-between",
];
const BUTTON_ROW: &[&str] = &[
    "div.pf-v5-c-form__group",
    "div.pf-v5-c-form__actions.pf-v5-u-pt-xs.pf-v5-u-flex-wrap",
];
const PRIMARY: &[&str] = &["button#kc-login.pf-v5-c-button.pf-m-primary.pf-m-block"];
const FOOTER: &[&str] = &[
    "div.pf-v5-c-login__main-footer",
    "div#kc-info.pf-v5-c-login__main-footer-band.pf-v5-c-form.pf-v5-u-w-100",
    "div#kc-info-wrapper.pf-v5-c-login__main-footer-band-item",
    "div#kc-registration-container",
    "div#kc-registration",
    "span",
];
const FIELD_ERROR: &[&str] = &[
    "div#input-error-container-username",
    "div.pf-v5-c-form__helper-text",
    "div.pf-v5-c-helper-text.pf-v5-u-display-flex.pf-v5-u-justify-content-space-between",
    "div#input-error-username.pf-v5-c-helper-text__item.pf-m-error",
    "span.pf-v5-c-helper-text__item-text.pf-m-error.kc-feedback-text",
];

const LINK: &[&str] = &[
    "div.pf-v5-c-helper-text__item",
    "span.pf-v5-c-helper-text__item-text",
    "a",
];

/// Every text the check measures. A waiver names one of them.
pub const PAIRS: &[Pair] = &[
    pair(
        "page-heading",
        &[
            LOGIN,
            &[
                "header#kc-header.pf-v5-c-login__header",
                "div#kc-header-wrapper.pf-v5-c-brand",
            ],
        ],
    ),
    pair(
        "title",
        &[
            LOGIN,
            CARD,
            &[
                "div.pf-v5-c-login__main-header",
                "h1#kc-page-title.pf-v5-c-title.pf-m-3xl",
            ],
        ],
    ),
    pair(
        "alert",
        &[
            LOGIN,
            CARD,
            BODY,
            &[
                "div.pf-v5-c-alert.pf-m-inline.pf-v5-u-mb-md.pf-m-danger",
                "span.pf-v5-c-alert__title.kc-feedback-text",
            ],
        ],
    ),
    pair(
        "label",
        &[
            LOGIN,
            CARD,
            BODY,
            LOGIN_FORM,
            GROUP,
            LABEL,
            &["span.pf-v5-c-form__label-text"],
        ],
    ),
    pair(
        "required-mark",
        &[
            LOGIN,
            CARD,
            BODY,
            REGISTER_FORM,
            GROUP,
            LABEL,
            &["span.pf-v5-c-form__label-required"],
        ],
    ),
    pair(
        "field",
        &[
            LOGIN,
            CARD,
            BODY,
            LOGIN_FORM,
            GROUP,
            &["span.pf-v5-c-form-control", "input#username"],
        ],
    ),
    pair(
        "field-error",
        &[LOGIN, CARD, BODY, LOGIN_FORM, GROUP, FIELD_ERROR],
    ),
    pair(
        "helper-text",
        &[
            LOGIN,
            CARD,
            BODY,
            &[
                "div.pf-v5-u-mb-md-on-md",
                "div.subtitle",
                "span.pf-v5-c-helper-text__item-text",
            ],
        ],
    ),
    pair(
        "check-label",
        &[
            LOGIN,
            CARD,
            BODY,
            LOGIN_FORM,
            GROUP,
            HELPER,
            &[
                "div.pf-v5-c-check",
                "label.pf-v5-c-check",
                "span.pf-v5-c-check__label",
            ],
        ],
    ),
    pair(
        "link",
        &[LOGIN, CARD, BODY, LOGIN_FORM, GROUP, HELPER, LINK],
    ),
    hovered(
        "link-hover",
        &[LOGIN, CARD, BODY, LOGIN_FORM, GROUP, HELPER, LINK],
    ),
    pair(
        "primary-button",
        &[LOGIN, CARD, BODY, LOGIN_FORM, BUTTON_ROW, PRIMARY],
    ),
    hovered(
        "primary-button-hover",
        &[LOGIN, CARD, BODY, LOGIN_FORM, BUTTON_ROW, PRIMARY],
    ),
    pair(
        "secondary-button",
        &[
            LOGIN,
            CARD,
            BODY,
            &[
                "form#kc-select-try-another-way-form",
                "a#try-another-way.pf-v5-c-button.pf-m-secondary.pf-m-block.pf-v5-u-mt-md-on-md",
            ],
        ],
    ),
    pair("footer-text", &[LOGIN, CARD, BODY, FOOTER]),
    pair("footer-link", &[LOGIN, CARD, BODY, FOOTER, &["a"]]),
];

const fn pair(name: &'static str, parts: &'static [&'static [&'static str]]) -> Pair {
    Pair {
        name,
        hover: false,
        parts,
    }
}

const fn hovered(name: &'static str, parts: &'static [&'static [&'static str]]) -> Pair {
    Pair {
        name,
        hover: true,
        parts,
    }
}

impl Pair {
    /// The elements from `body` down to the text.
    pub fn elements(&self) -> impl Iterator<Item = Element> + use<> {
        self.parts
            .iter()
            .flat_map(|part| part.iter().copied())
            .map(element)
    }
}

/// Reads `tag#id.class.class`.
fn element(text: &'static str) -> Element {
    let (head, classes) = text.split_once('.').unwrap_or((text, ""));
    let (tag, id) = head.split_once('#').unwrap_or((head, ""));
    Element {
        tag,
        id,
        classes: classes.replace('.', " "),
        mode: None,
    }
}
