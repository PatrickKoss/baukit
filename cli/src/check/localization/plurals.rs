//! Plural keys with the suffixes of i18next, and the plural forms that each language has.

use std::collections::{BTreeMap, BTreeSet};

/// The form that every language has.
pub(super) const OTHER: &str = "other";
const ZERO: &str = "zero";
const ONE: &str = "one";
const FORMS: [&str; 6] = [ZERO, ONE, "two", "few", "many", OTHER];
const ORDINAL_MARK: &str = "_ordinal";

/// Plural forms and the languages that have exactly these.
type LanguageForms = (&'static [&'static str], &'static [&'static str]);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Kind {
    Cardinal,
    Ordinal,
}

/// The message that the plural forms of one key belong to.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Group<'a> {
    base: &'a str,
    kind: Kind,
}

impl<'a> Group<'a> {
    /// The key of `form` in this group.
    pub(super) fn key(self, form: &str) -> String {
        let mark = match self.kind {
            Kind::Cardinal => "",
            Kind::Ordinal => ORDINAL_MARK,
        };
        format!("{}{mark}_{form}", self.base)
    }

    /// The forms `locale` needs. i18next reads a cardinal `_zero` in every language, so a reference
    /// that has one asks for it everywhere. A language outside the table needs the reference's forms.
    pub(super) fn required_forms(
        self,
        locale: &str,
        reference: &str,
        in_reference: &BTreeMap<String, String>,
    ) -> BTreeSet<&'static str> {
        let mut forms: BTreeSet<_> = self
            .language_forms(locale)
            .or_else(|| self.language_forms(reference))
            .unwrap_or(&FORMS)
            .iter()
            .copied()
            .collect();
        if self.may_have_zero() && in_reference.contains_key(&self.key(ZERO)) {
            forms.insert(ZERO);
        }
        forms
    }

    /// Whether `locale` may have `form` beside the forms it needs.
    pub(super) fn is_optional(self, form: &str) -> bool {
        form == ZERO && self.may_have_zero()
    }

    /// Whether `form` of `locale` stands for several numbers, so that its text has to show the number.
    pub(super) fn needs_number(self, locale: &str, form: &str) -> bool {
        self.kind == Kind::Cardinal
            && form == ONE
            && language(locale).is_some_and(|code| ONE_ABOVE_ONE.contains(&code.as_str()))
    }

    fn may_have_zero(self) -> bool {
        self.kind == Kind::Cardinal
    }

    fn language_forms(self, locale: &str) -> Option<&'static [&'static str]> {
        let language = language(locale)?;
        let table = match self.kind {
            Kind::Cardinal => CARDINAL,
            Kind::Ordinal => ORDINAL,
        };
        table
            .iter()
            .find(|(_, languages)| languages.contains(&language.as_str()))
            .map(|(forms, _)| *forms)
    }
}

fn language(locale: &str) -> Option<String> {
    Some(locale.split(['-', '_']).next()?.to_ascii_lowercase())
}

/// The group and the form that the suffix of `key` names.
pub(super) fn parse(key: &str) -> Option<(Group<'_>, &'static str)> {
    let (stem, suffix) = key.rsplit_once('_')?;
    let form = FORMS.into_iter().find(|form| *form == suffix)?;
    let (base, kind) = match stem.strip_suffix(ORDINAL_MARK) {
        Some(base) => (base, Kind::Ordinal),
        None => (stem, Kind::Cardinal),
    };
    let names_a_message = !base.is_empty() && !base.ends_with('.');
    names_a_message.then_some((Group { base, kind }, form))
}

/// The plural messages of a catalog: those with `_other` and a second form in one of the locales.
pub(super) fn groups<'a>(
    catalogs: impl IntoIterator<Item = &'a BTreeMap<String, String>>,
) -> BTreeSet<Group<'a>> {
    let mut found = BTreeSet::new();
    for catalog in catalogs {
        let mut forms: BTreeMap<Group<'a>, BTreeSet<&str>> = BTreeMap::new();
        for (group, form) in catalog.keys().filter_map(|key| parse(key)) {
            forms.entry(group).or_default().insert(form);
        }
        found.extend(
            forms
                .into_iter()
                .filter(|(_, forms)| forms.len() > 1 && forms.contains(OTHER))
                .map(|(group, _)| group),
        );
    }
    found
}

/// The categories of the CLDR 48 plural rules, <https://www.unicode.org/cldr/charts/48/supplemental/language_plural_rules.html>.
const CARDINAL: &[LanguageForms] = &[
    (
        &["one", "few", "many", "other"],
        &[
            "be", "bel", "ces", "cs", "cze", "lit", "lt", "pl", "pol", "ru", "rus", "sk", "slk",
            "slo", "uk", "ukr",
        ],
    ),
    (
        &["one", "few", "other"],
        &[
            "bos", "bs", "cnr", "hbs", "hr", "hrv", "mo", "mol", "ro", "ron", "rum", "scc", "scr",
            "sh", "shi", "sr", "srp",
        ],
    ),
    (
        &["one", "many", "other"],
        &[
            "ca", "cat", "es", "fr", "fra", "fre", "it", "ita", "lld", "por", "pt", "scn", "spa",
            "vec",
        ],
    ),
    (
        &["one", "other"],
        &[
            "af", "afr", "ak", "aka", "alb", "als", "am", "amh", "an", "arg", "arm", "as", "asa",
            "asm", "ast", "az", "aze", "azj", "bal", "baq", "bcc", "bem", "ben", "bez", "bg",
            "bho", "bih", "bn", "brx", "bul", "ce", "ceb", "cgg", "che", "chr", "ckb", "cld",
            "csw", "da", "dan", "de", "deu", "dgo", "div", "doi", "drh", "drw", "dut", "dv", "ee",
            "ekk", "el", "ell", "en", "eng", "eo", "epo", "est", "et", "eu", "eus", "ewe", "fa",
            "fao", "fas", "fat", "ff", "fi", "fil", "fin", "fo", "fry", "fuc", "ful", "fur", "fy",
            "gaz", "geo", "ger", "gl", "glg", "gom", "gre", "gsw", "gu", "guj", "guw", "ha", "hau",
            "haw", "hi", "hin", "hu", "hun", "hy", "hye", "ia", "ice", "ido", "ie", "ile", "ina",
            "io", "is", "isl", "jgo", "ji", "jmc", "ka", "kab", "kaj", "kal", "kan", "kas", "kat",
            "kaz", "kcg", "khk", "kir", "kk", "kkj", "kl", "kmr", "kn", "kok", "ks", "ksb", "ku",
            "kur", "ky", "lb", "lg", "lij", "lin", "ln", "ltz", "lug", "mac", "mal", "mar", "mas",
            "mg", "mgo", "mk", "mkd", "ml", "mlg", "mn", "mon", "mr", "nah", "nb", "nbl", "nd",
            "nde", "ne", "nep", "nl", "nld", "nn", "nnh", "nno", "no", "nob", "nor", "npi", "nr",
            "nso", "ny", "nya", "nyn", "om", "or", "ori", "orm", "ory", "os", "oss", "pa", "pan",
            "pap", "pbu", "pcm", "per", "pes", "plt", "prp", "prs", "ps", "pus", "rm", "rof",
            "roh", "rwk", "saq", "sc", "sd", "sdh", "seh", "si", "sin", "sn", "sna", "snd", "so",
            "som", "sot", "sq", "sqi", "src", "srd", "ss", "ssw", "ssy", "st", "sv", "sw", "swa",
            "swc", "swe", "swh", "syr", "ta", "tam", "te", "tel", "teo", "tgl", "ti", "tig", "tir",
            "tk", "tl", "tn", "tnf", "tr", "ts", "tsn", "tso", "tuk", "tur", "twi", "tzm", "ug",
            "uig", "ur", "urd", "uz", "uzb", "uzn", "ve", "ven", "vo", "vol", "vun", "wa", "wae",
            "wln", "xh", "xho", "xog", "ydd", "yi", "yid", "zu", "zul",
        ],
    ),
    (
        &["one", "two", "few", "many", "other"],
        &["br", "bre", "ga", "gle", "glv", "gv", "mlt", "mt", "sgs"],
    ),
    (
        &["one", "two", "few", "other"],
        &["dsb", "gd", "gla", "hsb", "sl", "slv"],
    ),
    (
        &["one", "two", "other"],
        &[
            "he", "heb", "ike", "iku", "iu", "iw", "naq", "sat", "se", "sma", "sme", "smi", "smj",
            "smn", "sms",
        ],
    ),
    (
        &["other"],
        &[
            "adp", "bam", "bm", "bo", "bod", "bur", "chi", "cmn", "dz", "dzo", "hnj", "ibo", "id",
            "ig", "ii", "iii", "in", "ind", "ja", "jav", "jaw", "jbo", "jpn", "jv", "jw", "kde",
            "kea", "khm", "km", "ko", "kor", "lao", "lkt", "lo", "may", "ms", "msa", "my", "mya",
            "nqo", "osa", "sag", "sah", "ses", "sg", "su", "sun", "th", "tha", "tib", "to", "ton",
            "tpi", "vi", "vie", "wo", "wol", "yo", "yor", "yue", "zh", "zho", "zsm",
        ],
    ),
    (
        &["zero", "one", "other"],
        &["blo", "chv", "cv", "ksh", "lag", "lav", "lv", "lvs", "prg"],
    ),
    (
        &["zero", "one", "two", "few", "many", "other"],
        &["ar", "ara", "arb", "ars", "cor", "cy", "cym", "kw", "wel"],
    ),
];

/// The languages whose cardinal `one` also stands for a whole number above 1, such as 21 in Russian.
const ONE_ABOVE_ONE: &[&str] = &[
    "be", "bel", "bos", "br", "bre", "bs", "ceb", "cnr", "dsb", "fil", "gd", "gla", "glv", "gv",
    "hbs", "hr", "hrv", "hsb", "ice", "is", "isl", "lav", "lit", "lt", "lv", "lvs", "mac", "mk",
    "mkd", "prg", "ru", "rus", "scc", "scr", "sgs", "sh", "sl", "slv", "sr", "srp", "tgl", "tl",
    "tzm", "uk", "ukr",
];

const ORDINAL: &[LanguageForms] = &[
    (&["few", "other"], &["be", "bel", "tk", "tuk", "uk", "ukr"]),
    (
        &["many", "other"],
        &[
            "it", "ita", "kaz", "kk", "lij", "lld", "sc", "scn", "src", "srd", "vec",
        ],
    ),
    (&["one", "few", "many", "other"], &["az", "aze", "azj"]),
    (
        &["one", "many", "other"],
        &["alb", "als", "cor", "geo", "ka", "kat", "kw", "sq", "sqi"],
    ),
    (
        &["one", "other"],
        &[
            "arm", "bal", "bcc", "fil", "fr", "fra", "fre", "ga", "gle", "hu", "hun", "hy", "hye",
            "lao", "lo", "may", "mo", "mol", "ms", "msa", "ne", "nep", "npi", "ro", "ron", "rum",
            "sv", "swe", "tgl", "tl", "vi", "vie", "zsm",
        ],
    ),
    (
        &["one", "two", "few", "many", "other"],
        &[
            "as", "asm", "ben", "bn", "gu", "guj", "hi", "hin", "or", "ori", "ory", "prp",
        ],
    ),
    (
        &["one", "two", "few", "other"],
        &[
            "ca", "cat", "en", "eng", "gd", "gla", "gom", "kok", "mar", "mr",
        ],
    ),
    (&["one", "two", "many", "other"], &["mac", "mk", "mkd"]),
    (
        &["other"],
        &[
            "adp", "af", "afr", "ak", "aka", "am", "amh", "an", "ar", "ara", "arb", "arg", "ars",
            "asa", "ast", "bam", "baq", "bem", "bez", "bg", "bho", "bih", "bm", "bo", "bod", "bos",
            "br", "bre", "brx", "bs", "bul", "bur", "ce", "ceb", "ces", "cgg", "che", "chi", "chr",
            "chv", "ckb", "cld", "cmn", "cnr", "cs", "csw", "cv", "cze", "da", "dan", "de", "deu",
            "dgo", "div", "doi", "drh", "drw", "dsb", "dut", "dv", "dz", "dzo", "ee", "ekk", "el",
            "ell", "eo", "epo", "es", "est", "et", "eu", "eus", "ewe", "fa", "fao", "fas", "fat",
            "ff", "fi", "fin", "fo", "fry", "fuc", "ful", "fur", "fy", "gaz", "ger", "gl", "glg",
            "glv", "gre", "gsw", "guw", "gv", "ha", "hau", "haw", "hbs", "he", "heb", "hnj", "hr",
            "hrv", "hsb", "ia", "ibo", "ice", "id", "ido", "ie", "ig", "ii", "iii", "ike", "iku",
            "ile", "in", "ina", "ind", "io", "is", "isl", "iu", "iw", "ja", "jav", "jaw", "jbo",
            "jgo", "ji", "jmc", "jpn", "jv", "jw", "kab", "kaj", "kal", "kan", "kas", "kcg", "kde",
            "kea", "khk", "khm", "kir", "kkj", "kl", "km", "kmr", "kn", "ko", "kor", "ks", "ksb",
            "ksh", "ku", "kur", "ky", "lag", "lav", "lb", "lg", "lin", "lit", "lkt", "ln", "lt",
            "ltz", "lug", "lv", "lvs", "mal", "mas", "mg", "mgo", "ml", "mlg", "mlt", "mn", "mon",
            "mt", "my", "mya", "nah", "naq", "nb", "nbl", "nd", "nde", "nl", "nld", "nn", "nnh",
            "nno", "no", "nob", "nor", "nqo", "nr", "nso", "ny", "nya", "nyn", "om", "orm", "os",
            "osa", "oss", "pa", "pan", "pap", "pbu", "pcm", "per", "pes", "pl", "plt", "pol",
            "por", "prg", "prs", "ps", "pt", "pus", "rm", "rof", "roh", "ru", "rus", "rwk", "sag",
            "sah", "saq", "sat", "scc", "scr", "sd", "sdh", "se", "seh", "ses", "sg", "sgs", "sh",
            "shi", "si", "sin", "sk", "sl", "slk", "slo", "slv", "sma", "sme", "smi", "smj", "smn",
            "sms", "sn", "sna", "snd", "so", "som", "sot", "spa", "sr", "srp", "ss", "ssw", "ssy",
            "st", "su", "sun", "sw", "swa", "swc", "swh", "syr", "ta", "tam", "te", "tel", "teo",
            "th", "tha", "ti", "tib", "tig", "tir", "tn", "tnf", "to", "ton", "tpi", "tr", "ts",
            "tsn", "tso", "tur", "twi", "tzm", "ug", "uig", "ur", "urd", "uz", "uzb", "uzn", "ve",
            "ven", "vo", "vol", "vun", "wa", "wae", "wln", "wo", "wol", "xh", "xho", "xog", "ydd",
            "yi", "yid", "yo", "yor", "yue", "zh", "zho", "zu", "zul",
        ],
    ),
    (&["zero", "one", "few", "other"], &["blo"]),
    (
        &["zero", "one", "two", "few", "many", "other"],
        &["cy", "cym", "wel"],
    ),
];
