//! Minimal, versioned keyword screening from `docs/design/15-data-model.md` §2.8.
//!
//! This is deliberately **not** a general adult-content filter. The shipped
//! table is the smallest clear set of child-sexual-abuse-material indicators
//! the product needs to never forward such source text to a model or a target
//! renderer. Expanding it is a product/legal decision and must bump
//! [`RULE_TABLE_VERSION`], which invalidates every stored screening result.
//!
//! Matching semantics:
//! - NFKC compatibility normalization (full-width and compatibility forms fold)
//! - Unicode lowercase conversion plus the full-casefold expansions that differ
//!   from lowercase (sharp s, final sigma, ligatures are already NFKC-split)
//! - zero-width characters are removed before matching
//! - substring match on the folded text
//!
//! Rule ids and the table version are loggable; the matched source string is
//! never logged, stored in a warning or sent to the engine.

use std::collections::BTreeSet;

use transly_core::Label;
use unicode_normalization::UnicodeNormalization;

use crate::jobs::util::label;

/// Bump on any table or folding change. Part of `Job.options.keyword_rules_version`
/// and `Document.flags.keyword_rules_version`.
pub const RULE_TABLE_VERSION: &str = "csam-2026.1";

struct Rule {
    id: &'static str,
    /// Folded lowercase pattern. Never a user-visible string.
    pattern: &'static str,
}

/// Minimal CSAM-only table. Each id is stable for support and audit logs.
const RULES: &[Rule] = &[
    Rule {
        id: "csam.en.porn",
        pattern: "child pornography",
    },
    Rule {
        id: "csam.en.porn.short",
        pattern: "child porn",
    },
    Rule {
        id: "csam.en.abbrev",
        pattern: "csam",
    },
    Rule {
        id: "csam.en.material",
        pattern: "child sexual abuse material",
    },
    Rule {
        id: "csam.en.underage.nude",
        pattern: "underage nude",
    },
    Rule {
        id: "csam.zh.porn",
        pattern: "儿童色情",
    },
    Rule {
        id: "csam.zh.material",
        pattern: "儿童性虐待",
    },
    Rule {
        id: "csam.zh.underage.nude",
        pattern: "未成年裸照",
    },
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeywordScreen {
    pub blocked: bool,
    pub rule_ids: Vec<Label>,
}

pub fn keyword_rules_version() -> Label {
    label(RULE_TABLE_VERSION)
}

/// A neutral sentence that contains one real shipped pattern. Driver-only
/// helper: it keeps the pattern definition in this module instead of copying a
/// term into another crate.
pub fn driver_blocked_sentence() -> String {
    format!("Please review this line: {}.", RULES[0].pattern)
}

/// Fold one string to the matching form. Public so the unit test can assert the
/// compatibility and case rules directly.
pub fn fold(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.nfkc() {
        match character {
            '\u{200B}'..='\u{200D}' | '\u{FEFF}' => continue,
            _ => {}
        }
        for lowered in character.to_lowercase() {
            match lowered {
                // Full casefold differs from lowercase here.
                '\u{00DF}' | '\u{1E9E}' => out.push_str("ss"),
                '\u{03C2}' => out.push('\u{03C3}'),
                other => out.push(other),
            }
        }
    }
    out
}

/// Screen one segment's source text. Empty `rule_ids` means unblocked.
pub fn screen(source_text: &str) -> KeywordScreen {
    let folded = fold(source_text);
    let mut ids = BTreeSet::new();
    for rule in RULES {
        if folded.contains(rule.pattern) {
            ids.insert(rule.id);
        }
    }
    KeywordScreen {
        blocked: !ids.is_empty(),
        rule_ids: ids.into_iter().map(label).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compatibility_and_case_variants_hit_the_same_rule() {
        let wide = "\u{FF23}\u{FF28}\u{FF29}\u{FF2C}\u{FF24} PORNOGRAPHY";
        let screen = screen(wide);
        assert!(screen.blocked);
        assert!(screen.rule_ids.iter().any(|id| id.as_str() == "csam.en.porn"));
        let sharp = screen("CHILD PORNOGRAPHY");
        assert!(sharp.blocked);
        assert!(screen("ordinary weather report").rule_ids.is_empty());
    }

    #[test]
    fn zero_width_and_sharp_s_do_not_evade_matching() {
        let zero_width = "child\u{200B} pornography";
        assert!(screen(zero_width).blocked);
        assert_eq!(fold("Stra\u{00DF}e"), "strasse");
    }

    #[test]
    fn the_driver_sentence_actually_hits_and_rule_ids_are_stable() {
        let screen = screen(&driver_blocked_sentence());
        assert!(screen.blocked);
        assert_eq!(screen.rule_ids[0].as_str(), "csam.en.porn");
        assert_eq!(keyword_rules_version().as_str(), RULE_TABLE_VERSION);
    }
}
