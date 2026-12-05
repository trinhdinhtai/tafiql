//! UI strings via fluent (FTL).
//!
//! English + Vietnamese with English as the fallback (user story 33).
//! The FTL sources ship inside the binary via `include_str!`, but the
//! [`FluentBundle`]s are built lazily on the first lookup, so startup
//! doesn't pay for them.

use std::cell::OnceCell;
use std::rc::Rc;
use std::time::Duration;

use fluent::{FluentArgs, FluentBundle, FluentResource, FluentValue};
use gpui::Global;
use unic_langid::{langid, LanguageIdentifier};

const EN_FTL: &str = include_str!("../locales/en.ftl");
const VI_FTL: &str = include_str!("../locales/vi.ftl");

/// The UI languages tafiql ships with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiLanguage {
    English,
    Vietnamese,
}

impl UiLanguage {
    fn langid(self) -> LanguageIdentifier {
        match self {
            UiLanguage::English => langid!("en"),
            UiLanguage::Vietnamese => langid!("vi"),
        }
    }

    fn toggled(self) -> Self {
        match self {
            UiLanguage::English => UiLanguage::Vietnamese,
            UiLanguage::Vietnamese => UiLanguage::English,
        }
    }
}

/// The lazy-loaded fluent bundles, one per shipped language.
struct Bundles {
    en: FluentBundle<FluentResource>,
    vi: FluentBundle<FluentResource>,
}

impl Bundles {
    fn build() -> Self {
        Self {
            en: build_bundle(EN_FTL, UiLanguage::English.langid()),
            vi: build_bundle(VI_FTL, UiLanguage::Vietnamese.langid()),
        }
    }

    fn for_language(&self, language: UiLanguage) -> &FluentBundle<FluentResource> {
        match language {
            UiLanguage::English => &self.en,
            UiLanguage::Vietnamese => &self.vi,
        }
    }
}

fn build_bundle(ftl: &'static str, langid: LanguageIdentifier) -> FluentBundle<FluentResource> {
    let resource =
        FluentResource::try_new(ftl.to_string()).expect("shipped FTL source must be valid");
    let mut bundle = FluentBundle::new(vec![langid]);
    // Unicode isolation marks around placeables render as stray glyphs.
    bundle.set_use_isolating(false);
    bundle
        .add_resource(resource)
        .expect("shipped FTL source must parse");
    bundle
}

/// Global i18n state: the current UI language plus its lazily built bundles.
/// Cloning is cheap: clones share the bundles.
#[derive(Clone)]
pub struct I18n {
    language: UiLanguage,
    bundles: Rc<OnceCell<Bundles>>,
}

impl Global for I18n {}

impl I18n {
    pub fn new(language: UiLanguage) -> Self {
        Self {
            language,
            bundles: Rc::default(),
        }
    }

    pub fn set_language(&mut self, language: UiLanguage) {
        self.language = language;
    }

    /// A duration in milliseconds with two decimals, written the way the
    /// UI language writes decimals: `3.31` in English, `3,31` in Vietnamese.
    pub fn milliseconds(&self, duration: Duration) -> String {
        let text = format!("{:.2}", duration.as_secs_f64() * 1000.0);
        match self.language {
            UiLanguage::English => text,
            UiLanguage::Vietnamese => text.replace('.', ","),
        }
    }

    /// A count with its thousands grouped the way the UI language groups
    /// them: `9,800,000` in English, `9.800.000` in Vietnamese.
    pub fn count(&self, count: u64) -> String {
        let separator = match self.language {
            UiLanguage::English => ',',
            UiLanguage::Vietnamese => '.',
        };
        let digits = count.to_string();
        let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
        for (i, digit) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                grouped.push(separator);
            }
            grouped.push(digit);
        }
        grouped
    }

    /// Switch between English and Vietnamese.
    pub fn toggle_language(&mut self) {
        self.set_language(self.language.toggled());
    }

    /// Look up `msg_id` in the current language, falling back to English.
    pub fn tr(&self, msg_id: &str) -> String {
        self.tr_args(msg_id, &[])
    }

    /// Look up `msg_id` with named arguments, e.g. `[("host", "db1".into())]`.
    pub fn tr_args(&self, msg_id: &str, args: &[(&str, FluentValue<'_>)]) -> String {
        let mut fluent_args = FluentArgs::new();
        for (name, value) in args {
            fluent_args.set(*name, value.clone());
        }
        let bundles = self.bundles.get_or_init(Bundles::build);
        format_message(bundles.for_language(self.language), msg_id, &fluent_args)
            .or_else(|| format_message(&bundles.en, msg_id, &fluent_args))
            .unwrap_or_else(|| msg_id.to_string())
    }
}

fn format_message(
    bundle: &FluentBundle<FluentResource>,
    msg_id: &str,
    args: &FluentArgs<'_>,
) -> Option<String> {
    let message = bundle.get_message(msg_id)?;
    let pattern = message.value()?;
    let mut errors = Vec::new();
    let formatted = bundle.format_pattern(pattern, Some(args), &mut errors);
    Some(formatted.trim().to_string())
}
