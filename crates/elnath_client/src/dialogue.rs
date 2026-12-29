//! Embedded, client-only speech. The same line goes to the HUD and the addressed rig.
use crate::{expression::Reply, hud::Feedback};
use bevy::{ecs::system::SystemParam, log::warn_once, prelude::*};
use elnath_core::{Dialogue, ItemKind, Personality};
use fluent_bundle::{FluentArgs, FluentResource, concurrent::FluentBundle};
use std::collections::HashMap;
use unic_langid::LanguageIdentifier;

/// A locale tag with its base file, then one file per panel. A panel's strings
/// live in `panels/<feature>.<tag>.ftl`, so panels never edit the same file.
macro_rules! locale {
    ($tag:literal) => {
        locale!(
            $tag: "focus", "craft", "combat", "wilds", "plots", "civics", "forge", "duel"
        )
    };
    ($tag:literal: $($panel:literal),+) => {
        (
            $tag,
            &[
                include_str!(concat!("../../../assets/locales/", $tag, ".ftl")),
                $(include_str!(concat!(
                    "../../../assets/locales/panels/", $panel, ".", $tag, ".ftl"
                )),)+
            ],
        )
    };
}

const LOCALES: [(&str, &[&str]); 2] = [locale!("en-US"), locale!("ja-JP")];

#[derive(Resource)]
pub struct Speech {
    /// The chosen locale, then English for anything it lacks.
    bundles: Vec<FluentBundle<FluentResource>>,
    literals: HashMap<&'static str, &'static str>,
}

macro_rules! tr {
    ($speech:expr, $key:expr, $($name:ident = $value:expr),+ $(,)?) => {{
        let key = $key;
        let mut args = fluent_bundle::FluentArgs::new();
        $(args.set(stringify!($name), $value);)+
        $speech.format(key, &args)
    }};
}
pub(crate) use tr;

impl Default for Speech {
    fn default() -> Self {
        Self::new("en-US")
    }
}

/// Load what parses. A damaged entry costs its own line, never the session. A
/// key defined twice, in one file or two, is a fault and keeps its first text.
fn load(tag: &str, sources: &[&str]) -> (FluentBundle<FluentResource>, Vec<String>) {
    let mut faults = vec![];
    let locale = tag.parse::<LanguageIdentifier>().unwrap_or_else(|error| {
        faults.push(format!("{tag}: {error}"));
        default()
    });
    let mut bundle = FluentBundle::new_concurrent(vec![locale]);
    // Both locales are LTR. Invisible isolation marks would delay mouth cues.
    bundle.set_use_isolating(false);
    for &source in sources {
        let resource =
            FluentResource::try_new(source.to_owned()).unwrap_or_else(|(rest, errors)| {
                faults.extend(errors.iter().map(|error| format!("{tag}: {error}")));
                rest
            });
        if let Err(errors) = bundle.add_resource(resource) {
            faults.extend(errors.iter().map(|error| format!("{tag}: {error}")));
        }
    }
    (bundle, faults)
}

impl Speech {
    pub fn new(request: &str) -> Self {
        let requested = request.parse::<LanguageIdentifier>().ok();
        let (tag, files) = LOCALES
            .iter()
            .copied()
            .find(|(tag, _)| requested.as_ref().is_some_and(|id| id == tag))
            .unwrap_or(LOCALES[0]);
        let mut sources = vec![(tag, files)];
        if tag != LOCALES[0].0 {
            sources.push(LOCALES[0]);
        }
        Self::from_sources(&sources)
    }

    fn from_sources(sources: &[(&str, &[&str])]) -> Self {
        let bundles = sources
            .iter()
            .map(|(tag, files)| {
                let (bundle, faults) = load(tag, files);
                for fault in faults {
                    error!("Damaged dialogue: {fault}");
                }
                bundle
            })
            .collect();
        // Existing diagnostics and generated drives are English in the
        // simulation. Index their single-line literals only for display.
        let literals = LOCALES[0]
            .1
            .iter()
            .flat_map(|source| source.lines())
            .filter_map(|line| {
                let (id, value) = line.split_once(" = ")?;
                (id.starts_with("reason-") || id.starts_with("drive-")).then_some((value, id))
            })
            .collect();
        Self { bundles, literals }
    }

    /// Whether the chosen locale is Japanese, whose lines follow [`wrap_jlreq`].
    pub fn is_japanese(&self) -> bool {
        self.bundles
            .first()
            .is_some_and(|bundle| bundle.locales[0].language.as_str() == "ja")
    }

    pub fn literal(&self, source: &str) -> String {
        self.literals
            .get(source)
            .map_or_else(|| source.to_owned(), |key| self.label(key))
    }

    pub fn label(&self, key: &str) -> String {
        self.format(key, &FluentArgs::new())
    }

    pub fn item(&self, kind: ItemKind) -> String {
        self.label(match kind {
            ItemKind::Reed => "item-reed",
            ItemKind::Clay => "item-clay",
            ItemKind::Ore => "item-ore",
            ItemKind::Blade => "item-blade",
            ItemKind::Pot => "item-pot",
            ItemKind::HerbalTonic => "item-tonic",
            ItemKind::WayfarerRation => "item-ration",
            ItemKind::TeaLeaf => "item-tea-leaf",
        })
    }

    /// Presentation never stops play. English covers a message the locale lacks
    /// or cannot complete. Missing everywhere, a message shows as `{key}` and a
    /// variable as Fluent's own `{$name}`. No shipped line has a brace.
    pub fn format(&self, key: &str, args: &FluentArgs) -> String {
        let (line, faults) = self.render(key, args);
        if !faults.is_empty() {
            warn_once!("Dialogue {key}: {}", faults.join(", "));
        }
        line
    }

    /// The first complete line, or else the first partial one, with every fault
    /// met on the way.
    fn render(&self, key: &str, args: &FluentArgs) -> (String, Vec<String>) {
        let mut faults = vec![];
        let mut partial = None;
        for bundle in &self.bundles {
            let tag = &bundle.locales[0];
            let Some(pattern) = bundle.get_message(key).and_then(|m| m.value()) else {
                faults.push(format!("missing in {tag}"));
                continue;
            };
            let mut errors = vec![];
            let line = bundle.format_pattern(pattern, Some(args), &mut errors);
            if errors.is_empty() {
                return (line.into_owned(), faults);
            }
            faults.extend(errors.iter().map(|error| format!("{tag}: {error}")));
            partial.get_or_insert_with(|| line.into_owned());
        }
        (partial.unwrap_or_else(|| format!("{{{key}}}")), faults)
    }

    pub fn resolve(&self, dialogue: Dialogue) -> String {
        use Dialogue::*;
        let mut args = FluentArgs::new();
        let key = match dialogue {
            Greeting(Personality::Patient) => "greet-patient",
            Greeting(Personality::Curious) => "greet-curious",
            Greeting(Personality::Cautious) => "greet-cautious",
            Greeting(Personality::Sociable) => "greet-sociable",
            Guarded => "greet-guarded",
            Trusted => "greet-trusted",
            Offer {
                kind,
                minimum_quality,
            } => {
                let item = match kind {
                    ItemKind::Blade => "blade",
                    ItemKind::Pot => "pot",
                    ItemKind::HerbalTonic => "tonic",
                    ItemKind::WayfarerRation => "ration",
                    ItemKind::Reed => "reed",
                    ItemKind::Clay => "clay",
                    ItemKind::Ore => "ore",
                    ItemKind::TeaLeaf => "tea-leaf",
                };
                args.set("item", self.format(item, &args));
                args.set("quality", minimum_quality);
                "offer"
            }
            Help { favours } => {
                args.set("count", favours);
                "help"
            }
            Thanks => "thanks",
            Gift {
                quality,
                skill_level,
            } => {
                args.set("quality", quality);
                args.set("level", skill_level);
                "gift"
            }
            OrderFilled { quality } => {
                args.set("quality", quality);
                "order-filled"
            }
            NewsCraft {
                witness,
                maker,
                quality,
            } => {
                args.set("witness", witness);
                args.set("maker", maker.to_string());
                args.set("quality", quality);
                "news-craft"
            }
            NewsHelp { witness }
            | NewsStorm { witness }
            | NewsSupplies { witness }
            | NewsSpace { witness } => {
                args.set("witness", witness);
                match dialogue {
                    NewsHelp { .. } => "news-help",
                    NewsStorm { .. } => "news-storm",
                    NewsSupplies { .. } => "news-supplies",
                    _ => "news-space",
                }
            }
        };
        self.format(key, &args)
    }
}

#[derive(SystemParam)]
pub struct Conversation<'w> {
    pub feedback: ResMut<'w, Feedback>,
    pub speech: Res<'w, Speech>,
    /// The region a reply is said in.
    valley: Res<'w, crate::Valley>,
    replies: MessageWriter<'w, Reply>,
}

impl Conversation<'_> {
    pub fn rejection(&mut self, tick: u64, reason: &str) {
        self.feedback.show(tick, self.speech.literal(reason));
    }

    pub fn present_reply(&mut self, tick: u64, slot: usize, speaker: &str, dialogue: Dialogue) {
        let line = self.speech.resolve(dialogue);
        self.feedback
            .speech(tick, self.valley.id, slot, speaker, &line);
        self.replies.write(Reply {
            slot,
            line,
            happy: matches!(
                dialogue,
                Dialogue::Gift { .. } | Dialogue::OrderFilled { .. } | Dialogue::Thanks
            ),
        });
    }
}

/// Returns `true` for JLREQ *gyōtō kinsoku* (line-start prohibited) characters:
/// closing brackets, CJK punctuation, prolonged sound mark, small kana, and
/// Japanese iteration marks that must not begin a wrapped line. ASCII and
/// half-width closers count too, since Japanese lines mix them in.
pub const fn is_line_start_prohibited(ch: char) -> bool {
    matches!(
        ch,
        '、' | '。'
            | '，'
            | '．'
            | '・'
            | '：'
            | '；'
            | '？'
            | '！'
            | '）'
            | '」'
            | '』'
            | '】'
            | '》'
            | '〉'
            | '〕'
            | '］'
            | '〙'
            | '〗'
            | '｠'
            | '»'
            | '〟'
            | '｝'
            | '”'
            | '’'
            | 'ー'
            | '〜'
            | '～'
            | 'っ'
            | 'ゃ'
            | 'ゅ'
            | 'ょ'
            | 'ぁ'
            | 'ぃ'
            | 'ぅ'
            | 'ぇ'
            | 'ぉ'
            | 'ゎ'
            | 'ッ'
            | 'ャ'
            | 'ュ'
            | 'ョ'
            | 'ァ'
            | 'ィ'
            | 'ゥ'
            | 'ェ'
            | 'ォ'
            | 'ヮ'
            | 'ヵ'
            | 'ヶ'
            | '々'
            | 'ゝ'
            | 'ゞ'
            | 'ヽ'
            | 'ヾ'
            | 'ゕ'
            | 'ゖ'
            | '‼'
            | '⁇'
            | '⁈'
            | '⁉'
            | '!'
            | ')'
            | ','
            | '.'
            | ':'
            | ';'
            | '?'
            | ']'
            | '}'
            // Half-width full stop, closing bracket, comma and middle dot.
            | '\u{FF61}'
            | '\u{FF63}'..='\u{FF65}'
            // Half-width small kana and sound mark, then the voicing marks.
            | '\u{FF67}'..='\u{FF70}'
            | '\u{FF9E}'..='\u{FF9F}'
            // Small kana for Ainu.
            | '\u{31F0}'..='\u{31FF}'
    )
}

/// Returns `true` for JLREQ *gyōmatsu kinsoku* (line-end prohibited) opening
/// brackets and quotation marks that must not sit stranded at the end of a line.
pub const fn is_line_end_prohibited(ch: char) -> bool {
    matches!(
        ch,
        '（' | '「'
            | '『'
            | '【'
            | '《'
            | '〈'
            | '〔'
            | '［'
            | '〘'
            | '〖'
            | '｟'
            | '«'
            | '〝'
            | '｛'
            | '“'
            | '‘'
            | '('
            | '['
            | '{'
            | '\u{FF62}'
    )
}

const fn is_zero_width(ch: char) -> bool {
    matches!(
        ch,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{200C}'..='\u{200D}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{3099}'..='\u{309A}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FE20}'..='\u{FE2F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

const fn is_fullwidth(ch: char) -> bool {
    matches!(
        ch,
        '\u{1100}'..='\u{115F}'
            | '\u{2E80}'..='\u{303E}'
            | '\u{3040}'..='\u{3098}'
            | '\u{309B}'..='\u{30FF}'
            | '\u{31F0}'..='\u{31FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FE30}'..='\u{FE6F}'
            | '\u{FF01}'..='\u{FF60}'
            | '\u{FFE0}'..='\u{FFE6}'
            | '\u{20000}'..='\u{2FA1F}'
    )
}

const fn is_cjk_breakable(ch: char) -> bool {
    is_fullwidth(ch) || matches!(ch, '\u{FF61}'..='\u{FF9F}')
}

/// Symbols a fallback font can draw a whole em wide or more: general
/// punctuation, arrows, shapes, dingbats and emoji.
const fn is_wide_symbol(ch: char) -> bool {
    matches!(ch, '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{205E}' | '\u{2100}'..='\u{2BFF}')
        || matches!(ch, '\u{1F000}'..='\u{1FAFF}')
}

/// Terminal/HUD column width of a single Unicode scalar value:
/// `0` for combining/joiner marks, `2` for full-width CJK/kana/punctuation and
/// wide symbols, and `1` for ASCII/Latin/half-width characters.
pub const fn display_cols(ch: char) -> usize {
    if is_zero_width(ch) {
        0
    } else if is_fullwidth(ch) || is_wide_symbol(ch) {
        2
    } else {
        1
    }
}

/// Total display column width of a single line.
#[cfg(test)]
pub fn line_cols(text: &str) -> usize {
    text.chars().map(display_cols).sum()
}

/// Pure-std, zero-regex JLREQ *kinsoku shori* line wrapper.
///
/// Enforces line-start prohibited (*gyōtō kinsoku*) and line-end prohibited
/// (*gyōmatsu kinsoku*) rules via push-out (*oidashi*) for CJK/kana text while
/// preserving standard ASCII word-wrapping and explicit paragraph newlines.
/// Never panics and always makes forward progress even on narrow `max_cols`.
pub fn wrap_jlreq(text: &str, max_cols: usize) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for raw_para in text.split('\n') {
        let para = raw_para.strip_suffix('\r').unwrap_or(raw_para);
        if para.is_empty() || max_cols == 0 {
            lines.push(para.to_owned());
            continue;
        }
        wrap_paragraph_jlreq(para, max_cols, &mut lines);
    }
    lines
}

fn wrap_paragraph_jlreq(para: &str, max_cols: usize, out: &mut Vec<String>) {
    let chars: Vec<(usize, char, usize)> = para
        .char_indices()
        .map(|(byte, ch)| (byte, ch, display_cols(ch)))
        .collect();
    let len = chars.len();
    let mut start = 0usize;

    while start < len {
        // Measure how many characters fit within `max_cols`.
        let mut cols = 0usize;
        let mut end = start;
        while end < len {
            let w = chars[end].2;
            if cols + w > max_cols {
                break;
            }
            cols += w;
            end += 1;
        }

        // Remaining text fits cleanly on this line.
        if end == len {
            out.push(para[chars[start].0..].to_owned());
            break;
        }

        // If the overflowing character is whitespace, check whether breaking
        // right here leaves a legal line end and legal next line start.
        if chars[end].1.is_whitespace() {
            let mut next_start = end;
            while next_start < len && chars[next_start].1.is_whitespace() {
                next_start += 1;
            }
            if next_start == len {
                let trim_end = trim_trailing_ws(&chars, start, end);
                out.push(slice_chars(para, &chars, start, trim_end));
                break;
            }
            let trim_end = trim_trailing_ws(&chars, start, end);
            let legal_end = prev_base_char(&chars, start, trim_end)
                .is_none_or(|ch| !is_line_end_prohibited(ch));
            let legal_start = !is_line_start_prohibited(chars[next_start].1)
                && !is_zero_width(chars[next_start].1);
            if trim_end > start && legal_end && legal_start {
                out.push(slice_chars(para, &chars, start, trim_end));
                start = next_start;
                continue;
            }
        }

        // Walk backward from `end` to find the rightmost legal JLREQ/word break.
        if let Some((line_end, next_start)) = find_legal_break(&chars, start, end) {
            out.push(slice_chars(para, &chars, start, line_end));
            start = next_start;
            continue;
        }

        // No legal break exists before `end` (e.g. an overlong ASCII word or
        // an unbreakable run of kinsoku characters). Step back to a cut both
        // rules allow, or else guarantee forward progress without splitting
        // combining marks. Look past whitespace to the characters on either side
        // of the cut.
        let mut forced_end = (start + 1..=end)
            .rev()
            .find(|&cut| {
                let legal_start = chars[cut..]
                    .iter()
                    .map(|&(_, ch, _)| ch)
                    .find(|ch| !ch.is_whitespace())
                    .is_none_or(|ch| !is_zero_width(ch) && !is_line_start_prohibited(ch));
                let trim_end = trim_trailing_ws(&chars, start, cut);
                legal_start
                    && !prev_base_char(&chars, start, trim_end).is_some_and(is_line_end_prohibited)
            })
            .unwrap_or(end.max(start + 1));
        while forced_end < len && is_zero_width(chars[forced_end].1) {
            forced_end += 1;
        }
        out.push(slice_chars(para, &chars, start, forced_end));
        start = forced_end;
        while start < len && chars[start].1.is_whitespace() {
            start += 1;
        }
    }
}

fn trim_trailing_ws(chars: &[(usize, char, usize)], start: usize, mut end: usize) -> usize {
    while end > start && chars[end - 1].1.is_whitespace() {
        end -= 1;
    }
    end
}

fn prev_base_char(chars: &[(usize, char, usize)], start: usize, mut end: usize) -> Option<char> {
    while end > start {
        end -= 1;
        let ch = chars[end].1;
        if !is_zero_width(ch) {
            return Some(ch);
        }
    }
    None
}

fn find_legal_break(
    chars: &[(usize, char, usize)],
    start: usize,
    overflow_idx: usize,
) -> Option<(usize, usize)> {
    let len = chars.len();
    let max_k = overflow_idx.min(len.saturating_sub(1));
    for k in (start + 1..=max_k).rev() {
        let curr = chars[k].1;
        if is_zero_width(curr) || is_line_start_prohibited(curr) {
            continue;
        }
        let prev = chars[k - 1].1;
        if prev.is_whitespace() {
            // Breaking after whitespace trims the run; verify the last
            // non-whitespace character is not line-end prohibited.
            if curr.is_whitespace() {
                continue;
            }
            let trim_end = trim_trailing_ws(chars, start, k);
            if trim_end == start {
                continue;
            }
            if prev_base_char(chars, start, trim_end).is_some_and(is_line_end_prohibited) {
                continue;
            }
            return Some((trim_end, k));
        }
        if curr.is_whitespace() {
            continue;
        }
        let prev_base = prev_base_char(chars, start, k).unwrap_or(prev);
        if is_line_end_prohibited(prev_base) {
            continue;
        }
        if is_cjk_breakable(prev_base) || is_cjk_breakable(curr) {
            return Some((k, k));
        }
    }
    None
}

fn slice_chars(para: &str, chars: &[(usize, char, usize)], start: usize, end: usize) -> String {
    if start >= end || start >= chars.len() {
        return String::new();
    }
    let byte_start = chars[start].0;
    let byte_end = if end < chars.len() {
        chars[end].0
    } else {
        para.len()
    };
    para[byte_start..byte_end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Dialogue::*;

    #[test]
    fn craft_hearsay_stays_distinct_from_thanks_and_fulfilment() {
        let gift = Gift {
            quality: 58,
            skill_level: 2,
        };
        let filled = OrderFilled { quality: 58 };
        let news = NewsCraft {
            witness: "Mio",
            maker: 17,
            quality: 58,
        };
        for (tag, line, expected) in [
            ("en-US", Thanks, "Thank you!"),
            ("ja-JP", Thanks, "Arigatou!"),
            (
                "en-US",
                gift,
                "Thank you! Quality 58 from a level 2 artisan.",
            ),
            (
                "ja-JP",
                gift,
                "Arigatou! Reberu 2 no shokunin no waza da ne. Hinshitsu wa 58!",
            ),
            (
                "en-US",
                filled,
                "Thank you! Quality 58 fills my order perfectly.",
            ),
            (
                "ja-JP",
                filled,
                "Arigatou! Hinshitsu 58 nara chuumon doori da.",
            ),
            (
                "en-US",
                news,
                "I hear Mio got a quality 58 piece by maker #17.",
            ),
            (
                "ja-JP",
                news,
                "Mio ga shokunin #17 no hinshitsu 58 no shina o moratta sou da.",
            ),
        ] {
            assert_eq!(Speech::new(tag).resolve(line), expected, "{tag} {line:?}");
        }
    }

    #[test]
    fn bundles_match_and_every_message_renders() {
        use std::collections::BTreeSet;
        let keys = |sources: &[&'static str]| {
            sources
                .iter()
                .flat_map(|source| source.lines())
                .filter(|line| line.starts_with(char::is_alphabetic))
                .map(|line| line.split_once('=').unwrap().0.trim())
                .collect::<BTreeSet<_>>()
        };
        let english = keys(LOCALES[0].1);
        let mut args = FluentArgs::new();
        // Supply the English variables, including those in referenced patterns.
        for tail in LOCALES[0].1.iter().flat_map(|s| s.split('$').skip(1)) {
            let name = tail
                .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'))
                .next()
                .unwrap();
            args.set(name, 2);
        }
        for (tag, sources) in LOCALES {
            assert!(sources.iter().all(|source| source.is_ascii()));
            // Includes duplicate keys, which the set above would hide.
            assert_eq!(load(tag, sources).1, Vec::<String>::new());
            assert_eq!(keys(sources), english);
            let speech = Speech::new(tag);
            for id in &english {
                let (value, faults) = speech.render(id, &args);
                assert!(faults.is_empty(), "{tag} {id}: {faults:?}");
                assert!(!value.trim().is_empty() && value.is_ascii(), "{tag} {id}");
                assert!(!value.contains('{'), "{tag} {id}: {value}");
            }
            for (&literal, &id) in &speech.literals {
                assert_eq!(speech.literal(literal), speech.label(id));
                assert_eq!(speech.literal(literal) == literal, tag == "en-US");
            }
            assert_eq!(speech.literal("Custom drive"), "Custom drive");
        }
        for tag in ["bad!", "fr-FR", "ja", ""] {
            assert_eq!(Speech::new(tag).label("nearby"), "NEARBY");
        }
    }

    #[test]
    fn every_key_formats_in_every_locale() {
        let witness = "Ren";
        for (tag, _) in LOCALES {
            let speech = Speech::new(tag);
            assert_eq!(speech.bundles[0].locales[0].to_string(), tag);
            for line in [
                Greeting(Personality::Patient),
                Greeting(Personality::Curious),
                Greeting(Personality::Cautious),
                Greeting(Personality::Sociable),
                Guarded,
                Trusted,
                Thanks,
                Gift {
                    quality: 44,
                    skill_level: 3,
                },
                OrderFilled { quality: 58 },
                NewsCraft {
                    witness,
                    maker: 7,
                    quality: 44,
                },
                NewsHelp { witness },
                NewsStorm { witness },
                NewsSupplies { witness },
                NewsSpace { witness },
            ] {
                let text = speech.resolve(line);
                assert!(!text.is_empty() && crate::viseme::duration(&text) > 0.);
                assert!(!text.contains('{'), "{tag} {text}");
            }
            for kind in [
                ItemKind::Reed,
                ItemKind::Clay,
                ItemKind::Ore,
                ItemKind::Blade,
                ItemKind::Pot,
                ItemKind::HerbalTonic,
                ItemKind::WayfarerRation,
                ItemKind::TeaLeaf,
            ] {
                assert!(!speech.item(kind).is_empty());
                assert!(
                    speech
                        .resolve(Offer {
                            kind,
                            minimum_quality: 58
                        })
                        .contains("58")
                );
            }
            for favours in [0, 1, 2, u32::MAX] {
                assert!(!speech.resolve(Help { favours }).is_empty());
            }
        }
        let en = Speech::default();
        assert_eq!(en.resolve(Help { favours: 0 }), "Good to see you.");
        assert_eq!(en.resolve(Help { favours: 1 }), "I owe you a favour!");
        assert_eq!(
            en.resolve(Help { favours: 2 }),
            "That's 2 favours I owe you!"
        );
    }

    #[test]
    fn offer_binds_item_and_floor() {
        for (tag, kind, minimum_quality, expected) in [
            (
                "en-US",
                ItemKind::Blade,
                17,
                "Thanks! Could you bring me a blade of quality 17 or better?",
            ),
            (
                "en-US",
                ItemKind::Blade,
                71,
                "Thanks! Could you bring me a blade of quality 71 or better?",
            ),
            (
                "en-US",
                ItemKind::Pot,
                17,
                "Thanks! Could you bring me a pot of quality 17 or better?",
            ),
            (
                "en-US",
                ItemKind::Pot,
                71,
                "Thanks! Could you bring me a pot of quality 71 or better?",
            ),
            (
                "ja-JP",
                ItemKind::Blade,
                17,
                "Arigatou! Hinshitsu 17 ijou no ken o tanomeru?",
            ),
            (
                "ja-JP",
                ItemKind::Blade,
                71,
                "Arigatou! Hinshitsu 71 ijou no ken o tanomeru?",
            ),
            (
                "ja-JP",
                ItemKind::Pot,
                17,
                "Arigatou! Hinshitsu 17 ijou no tsubo o tanomeru?",
            ),
            (
                "ja-JP",
                ItemKind::Pot,
                71,
                "Arigatou! Hinshitsu 71 ijou no tsubo o tanomeru?",
            ),
        ] {
            let line = Speech::new(tag).resolve(Offer {
                kind,
                minimum_quality,
            });
            assert_eq!(line, expected, "{tag} {kind:?} {minimum_quality}");
        }
    }

    #[test]
    fn missing_or_damaged_dialogue_degrades_without_a_panic() {
        for (tag, _) in LOCALES {
            let speech = Speech::new(tag);
            assert_eq!(speech.label("no-such-key"), "{no-such-key}");
            assert_eq!(speech.label(""), "{}");
            assert_eq!(speech.label("\u{8449}\u{1f528}"), "{\u{8449}\u{1f528}}");
            // No variables at all, then a value of the wrong type for the plural.
            assert!(speech.label("offer").contains("{$item}"));
            assert!(speech.label("gifted-order").contains("{$name}"));
            let mut args = FluentArgs::new();
            args.set("count", "\u{4e8c}");
            assert!(speech.format("help", &args).contains('\u{4e8c}'));
            // Names, diagnostics and mouth cues are free of byte offsets.
            let witness = "\u{845b}\u{98fe}\u{5317}\u{658e}\u{1f468}\u{200d}\u{1f373} e\u{301}";
            let line = speech.resolve(NewsHelp { witness });
            assert!(line.contains(witness), "{line}");
            assert!(crate::viseme::duration(&line) > 0.);
            for tenth in 0..200 {
                crate::viseme::syllable(&line, tenth as f32 / 10.);
            }
            for reason in [
                "",
                "\u{7d20}\u{6750}\u{4e0d}\u{8db3} = \u{1f528}",
                "reason-full",
            ] {
                assert_eq!(speech.literal(reason), reason);
            }
        }
        // The rest of a damaged bundle still loads.
        let (bundle, faults) = load(
            "not a tag",
            &["a = \u{3042}\n= broken\na = twice\nb = ok\n"],
        );
        assert_eq!(faults.len(), 3, "{faults:?}");
        let speech = Speech {
            bundles: vec![bundle],
            literals: default(),
        };
        assert_eq!(speech.label("a"), "\u{3042}");
        assert_eq!(speech.label("b"), "ok");
    }

    #[test]
    fn a_gap_in_one_locale_reads_in_english() {
        let partial = "thanks = \u{3042}\u{308a}\u{304c}\u{3068}\u{3046}\n\
                       pack = { nowhere } { $count }\nhelp = { $count ->\n";
        let speech = Speech::from_sources(&[("ja-JP", &[partial]), LOCALES[0]]);
        let args = FluentArgs::new();
        // Native script loads as it is and needs no fallback.
        assert_eq!(
            speech.render("thanks", &args),
            ("\u{3042}\u{308a}\u{304c}\u{3068}\u{3046}".into(), vec![])
        );
        // Absent, then present with a dangling reference.
        assert_eq!(
            speech.render("nearby", &args),
            ("NEARBY".into(), vec!["missing in ja-JP".into()])
        );
        let mut pack = FluentArgs::new();
        pack.set("count", 3);
        pack.set("slots", 16);
        let (line, faults) = speech.render("pack", &pack);
        assert_eq!(line, "PACK   3 / 16   ///");
        assert_eq!(faults.len(), 1, "{faults:?}");
        assert_eq!(speech.resolve(Help { favours: 1 }), "I owe you a favour!");
        assert_eq!(speech.literal("Inventory full"), "Inventory full");
        // Neither language can complete these, so the chosen locale's text stays.
        assert_eq!(speech.label("pack"), "{nowhere} {$count}");
        let (line, faults) = speech.render("no-such-key", &args);
        assert_eq!(line, "{no-such-key}");
        assert_eq!(faults, ["missing in ja-JP", "missing in en-US"]);
        // English never consults another locale.
        assert_eq!(Speech::new("en-US").bundles.len(), 1);
    }

    #[test]
    fn translations_take_the_same_variables() {
        use std::collections::{BTreeMap, BTreeSet};
        let variables = |sources: &[&'static str]| {
            let mut found = BTreeMap::<_, BTreeSet<_>>::new();
            let mut id = "";
            for line in sources
                .iter()
                .flat_map(|source| source.lines())
                .filter(|line| !line.starts_with('#'))
            {
                if line.starts_with(char::is_alphabetic) {
                    id = line.split_once('=').unwrap().0.trim();
                }
                for tail in line.split('$').skip(1) {
                    let end = tail.find(|ch: char| !ch.is_ascii_alphanumeric());
                    found.entry(id).or_default().insert(&tail[..end.unwrap()]);
                }
            }
            found
        };
        let english = variables(LOCALES[0].1);
        assert!(english["help"].contains("count") && english["pack"].len() == 2);
        assert_eq!(english, variables(LOCALES[1].1));
    }

    #[test]
    fn panel_locales_load_and_reject_duplicate_keys() {
        use std::{collections::BTreeSet, path::Path};
        // The files on disk are the panels in the table, each in both locales.
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/locales/panels");
        let mut panels = BTreeSet::new();
        let mut count = 0;
        for entry in std::fs::read_dir(&folder).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            let (panel, tag) = name.strip_suffix(".ftl").unwrap().split_once('.').unwrap();
            assert!(LOCALES.iter().any(|&(known, _)| known == tag), "{name}");
            panels.insert(panel.to_owned());
            count += 1;
        }
        assert_eq!(panels.len(), 8, "{panels:?}");
        assert_eq!(count, panels.len() * LOCALES.len());
        let args = FluentArgs::new();
        for (tag, sources) in LOCALES {
            assert_eq!(sources.len(), 1 + panels.len(), "{tag}");
            let (bundle, faults) = load(tag, sources);
            assert!(faults.is_empty(), "{faults:?}");
            // One locale alone, so English cannot stand in for a gap.
            let alone = Speech {
                bundles: vec![bundle],
                literals: default(),
            };
            for panel in &panels {
                for part in ["title", "header"] {
                    let key = format!("{panel}-panel-{part}");
                    let (text, faults) = alone.render(&key, &args);
                    assert!(faults.is_empty() && !text.contains('{'), "{tag} {key}");
                    assert_eq!(Speech::new(tag).label(&key), text);
                }
            }
            assert_eq!(alone.is_japanese(), tag == "ja-JP");
        }
        assert_ne!(
            Speech::new("en-US").label("duel-panel-title"),
            Speech::new("ja-JP").label("duel-panel-title")
        );
        // A panel key already in the base file or another panel is a fault, and
        // the first text stays.
        for (key, sources) in [
            ("nearby", ["nearby = first", "nearby = second", "a = one"]),
            ("a", ["nearby = base", "a = first", "a = second\nb = kept"]),
        ] {
            let (bundle, faults) = load("en-US", &sources);
            assert_eq!(faults.len(), 1, "{faults:?}");
            assert!(faults[0].contains(key), "{faults:?}");
            let speech = Speech {
                bundles: vec![bundle],
                literals: default(),
            };
            assert_eq!(speech.label(key), "first");
        }
        let mut clash = LOCALES[0].1.to_vec();
        clash.push("craft = Taken by the base file\n");
        assert_eq!(load("en-US", &clash).1.len(), 1);
    }

    #[test]
    fn border_and_dodge_refusals_match_the_simulation_and_are_translated() {
        let atlas = concat!(
            include_str!("../../elnath_sim/src/atlas.rs"),
            include_str!("../../elnath_sim/src/simulation/check.rs"),
            include_str!("../../elnath_sim/src/simulation/state.rs"),
            include_str!("../../elnath_core/src/stamina.rs"),
        );
        let japanese = Speech::new("ja-JP");
        for reason in [
            "Actor outside the world",
            "Region not loaded",
            "Region generation failed",
            "Neighbouring regions differ in size",
            "Region source returned another region",
            "Simulation clock exhausted",
            "Out of sight",
            "Not enough stamina",
            "Still dodging",
            "Dodge needs footing",
        ] {
            assert!(atlas.contains(&format!("\"{reason}\"")), "{reason}");
            assert_eq!(Speech::default().literal(reason), reason);
            assert_ne!(japanese.literal(reason), reason);
        }
    }

    #[test]
    fn locale_flag_normalizes_and_falls_back_to_english() {
        for (input, expected) in [
            ("ja-jp", "Arigatou!"),
            ("en-US", "Thank you!"),
            ("bad!", "Thank you!"),
            ("fr-FR", "Thank you!"),
        ] {
            let options =
                crate::Options::parse(["--locale", input].into_iter().map(Into::into)).unwrap();
            assert_eq!(
                Speech::new(&options.locale.unwrap()).resolve(Thanks),
                expected
            );
        }
    }

    #[test]
    fn wrap_jlreq_enforces_gyoto_kinsoku_for_every_prohibited_start_char() {
        let gyoto = [
            '、', '。', '，', '．', '・', '：', '；', '？', '！', '）', '」', '』', '】', '》',
            '〉', 'ー', 'っ', 'ゃ', 'ゅ', 'ょ', 'ッ', 'ャ', 'ュ', 'ョ',
        ];
        for ch in gyoto {
            assert!(is_line_start_prohibited(ch), "missing gyoto char {ch}");
            // 5 full-width chars (10 cols) followed by the prohibited char at col 12.
            let sample = format!("あいうえお{ch}かきく");
            let lines = wrap_jlreq(&sample, 10);
            assert_eq!(lines.len(), 2, "char {ch}: {lines:?}");
            assert_eq!(lines[0], "あいうえ", "char {ch} should push out お");
            assert_eq!(lines[1], format!("お{ch}かきく"), "char {ch}");
            assert!(line_cols(&lines[0]) <= 10);
            assert!(line_cols(&lines[1]) <= 10);
            assert!(
                !lines[1]
                    .chars()
                    .next()
                    .is_some_and(is_line_start_prohibited),
                "line 2 started with prohibited {ch}: {lines:?}"
            );
        }
    }

    #[test]
    fn wrap_jlreq_enforces_gyomatsu_kinsoku_for_every_prohibited_end_char() {
        let gyomatsu = ['（', '「', '『', '【', '《', '〈'];
        for ch in gyomatsu {
            assert!(is_line_end_prohibited(ch), "missing gyomatsu char {ch}");
            // 4 full-width chars + opening bracket = 10 cols; next char overflows.
            let sample = format!("あいうえ{ch}かきく");
            let lines = wrap_jlreq(&sample, 10);
            assert_eq!(lines.len(), 2, "char {ch}: {lines:?}");
            assert_eq!(lines[0], "あいうえ", "char {ch} must not end line 1");
            assert_eq!(lines[1], format!("{ch}かきく"), "char {ch}");
            assert!(
                !lines[0].chars().last().is_some_and(is_line_end_prohibited),
                "line 1 ended with prohibited {ch}: {lines:?}"
            );
        }
    }

    #[test]
    fn wrap_jlreq_handles_consecutive_kinsoku_and_mixed_ascii() {
        // Consecutive closing + period pushed out together.
        let lines = wrap_jlreq("あいうえお」。かき", 10);
        assert_eq!(lines, vec!["あいうえ", "お」。かき"]);

        // Consecutive opening brackets pushed to next line together, and
        // consecutive closing brackets keep their preceding base char.
        let lines = wrap_jlreq("あいう（「かき」）", 10);
        assert_eq!(lines, vec!["あいう", "（「か", "き」）"]);
        let nested = wrap_jlreq("あいう（「か」）", 10);
        assert_eq!(nested, vec!["あいう", "（「か」）"]);

        // Mixed CJK and ASCII tokens keep ASCII words intact.
        let mixed = wrap_jlreq("品質58以上のBladeを頼める？", 14);
        assert!(mixed.iter().all(|l| line_cols(l) <= 14), "{mixed:?}");
        assert!(mixed.iter().any(|l| l.contains("Blade")), "{mixed:?}");
        assert!(mixed.iter().any(|l| l.contains("58")), "{mixed:?}");
        for line in &mixed {
            assert!(!line.chars().next().is_some_and(is_line_start_prohibited));
            assert!(!line.chars().last().is_some_and(is_line_end_prohibited));
        }
    }

    #[test]
    fn wrap_jlreq_preserves_ascii_word_wrapping_and_edge_cases() {
        assert_eq!(
            wrap_jlreq("Hello, traveler. Take your time.", 16),
            vec!["Hello, traveler.", "Take your time."]
        );
        assert_eq!(
            wrap_jlreq("Hello, traveler. Take your time.", 15),
            vec!["Hello,", "traveler. Take", "your time."]
        );
        // Overlong single ASCII word breaks cleanly without panicking.
        assert_eq!(
            wrap_jlreq("supercalifragilistic", 8),
            vec!["supercal", "ifragili", "stic"]
        );
        // Explicit paragraphs and CRLF preserved.
        assert_eq!(
            wrap_jlreq("Line one\r\n\r\nLine two", 20),
            vec!["Line one", "", "Line two"]
        );
        // Empty input and degenerate widths never panic or infinite-loop.
        assert!(wrap_jlreq("", 10).is_empty());
        assert_eq!(wrap_jlreq("あいう", 0), vec!["あいう"]);
        assert_eq!(wrap_jlreq("あい", 1), vec!["あ", "い"]);
        assert_eq!(wrap_jlreq("「「「「", 4), vec!["「「", "「「"]);
        // Combining marks stay attached to their base character.
        let accented = wrap_jlreq("cafe\u{0301} あいう", 6);
        assert_eq!(accented, vec!["cafe\u{0301}", "あいう"]);
    }

    #[test]
    fn wrap_jlreq_applies_kinsoku_to_ascii_punctuation_and_forced_cuts() {
        // An ASCII or half-width closer after kana stays with its line.
        for ch in [
            '!', '?', ')', '.', ',', ']', '\u{FF61}', '\u{FF63}', '］', '〟',
        ] {
            let lines = wrap_jlreq(&format!("あいうえお{ch}かき"), 10);
            assert_eq!(lines[0], "あいうえ", "{ch}: {lines:?}");
        }
        for ch in ['(', '[', '［', '〝', '\u{FF62}'] {
            let lines = wrap_jlreq(&format!("あいうえ{ch}かき"), 10);
            assert_eq!(lines[0], "あいうえ", "{ch}: {lines:?}");
        }
        // A word cut by force moves the cut off its punctuation.
        assert_eq!(wrap_jlreq("abcdefgh!", 8), vec!["abcdefg", "h!"]);
        assert_eq!(wrap_jlreq("abcdefg(h", 8), vec!["abcdefg", "(h"]);
        // Whitespace dropped at a forced cut does not hide the mark beside it.
        assert_eq!(wrap_jlreq("abcd !x", 4), vec!["abc", "d !x"]);
        assert_eq!(wrap_jlreq("abcd  !x", 5), vec!["abc", "d  !x"]);
        assert_eq!(wrap_jlreq("abc( x", 5), vec!["abc", "( x"]);
        // With no legal earlier cut, the limit still applies.
        assert_eq!(wrap_jlreq("a !x", 1), vec!["a", "!", "x"]);
        // Nothing but closers leaves no legal cut, and still makes progress.
        assert_eq!(wrap_jlreq("！！！", 4), vec!["！！", "！"]);
        // Wide symbols take two columns without becoming kana break points.
        assert_eq!(line_cols("\u{1f528}…→"), 6);
        assert_eq!(wrap_jlreq("\u{1f528}\u{1f528}\u{1f528}", 4).len(), 2);
    }

    #[test]
    fn wrap_jlreq_keeps_decomposed_kana_dakuten_and_handakuten_zero_width_and_attached() {
        // Combining dakuten (U+3099) and handakuten (U+309A) occupy 0 columns.
        assert_eq!(display_cols('\u{3099}'), 0);
        assert_eq!(display_cols('\u{309A}'), 0);
        assert_eq!(line_cols("か\u{3099}"), 2);
        assert_eq!(line_cols("は\u{309A}"), 2);
        assert_eq!(line_cols("か\u{3099}き"), 4);

        // Exact regression: narrow 2-column wrap keeps combining mark with base kana.
        assert_eq!(wrap_jlreq("か\u{3099}き", 2), vec!["か\u{3099}", "き"]);
        // Even below one full-width char (1 col), forced progress keeps mark attached.
        assert_eq!(wrap_jlreq("か\u{3099}き", 1), vec!["か\u{3099}", "き"]);
        // Multiple combining marks (voicing + variation selector) stay attached.
        assert_eq!(
            wrap_jlreq("か\u{3099}\u{FE00}き", 2),
            vec!["か\u{3099}\u{FE00}", "き"]
        );

        // Handakuten decomposed sequence matches composed width and line breaks.
        assert_eq!(
            wrap_jlreq("は\u{309A}ひ\u{309A}ふ\u{309A}", 4),
            vec!["は\u{309A}ひ\u{309A}", "ふ\u{309A}"]
        );

        // Gyōtō kinsoku push-out matches composed form without splitting accent.
        assert_eq!(wrap_jlreq("あか\u{3099}。", 4), vec!["あ", "か\u{3099}。"]);
        assert_eq!(wrap_jlreq("あが。", 4), vec!["あ", "が。"]);

        // Decomposed voiced iteration mark (ゞ = ゝ + U+3099) honors gyōtō kinsoku.
        assert_eq!(
            wrap_jlreq("あいうえおゝ\u{3099}かき", 10),
            vec!["あいうえ", "おゝ\u{3099}かき"]
        );

        // CJK break after a decomposed kana before ASCII uses the base character.
        assert_eq!(wrap_jlreq("あか\u{3099}A", 4), vec!["あか\u{3099}", "A"]);
        assert_eq!(wrap_jlreq("あがA", 4), vec!["あが", "A"]);
    }
}
