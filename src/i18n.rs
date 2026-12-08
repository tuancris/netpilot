//! Two interface languages: English and Vietnamese.
//!
//! Settings → Language picks one; "System" follows the operating system.
//! `NETPILOT_LANG=en` or `NETPILOT_LANG=vi` overrides "System" (used by tests
//! and screenshots). The choice can change while the app runs.

use std::sync::atomic::{AtomicU8, Ordering};

use crate::settings::Language;

/// 0 = not resolved yet, 1 = English, 2 = Vietnamese.
static CURRENT: AtomicU8 = AtomicU8::new(0);

fn system() -> bool {
    match std::env::var("NETPILOT_LANG") {
        Ok(lang) if lang.starts_with("vi") => true,
        Ok(lang) if lang.starts_with("en") => false,
        _ => crate::sys::prefers_vietnamese(),
    }
}

/// Switch the interface language.
pub fn apply(language: Language) {
    let vi = match language {
        Language::System => system(),
        Language::English => false,
        Language::Vietnamese => true,
    };
    CURRENT.store(if vi { 2 } else { 1 }, Ordering::Relaxed);
}

pub fn vietnamese() -> bool {
    match CURRENT.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let vi = system();
            CURRENT.store(if vi { 2 } else { 1 }, Ordering::Relaxed);
            vi
        }
    }
}

/// `tr!("English", "Tiếng Việt")` picks the string for the interface language.
macro_rules! tr {
    ($en:expr, $vi:expr) => {
        if $crate::i18n::vietnamese() {
            $vi
        } else {
            $en
        }
    };
}
pub(crate) use tr;
