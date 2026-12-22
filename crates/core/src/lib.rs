use regex_automata::{
  Anchored, Input, Match as AutomataMatch, MatchKind, PatternSet,
  dfa::{Automaton, dense, regex::Regex as DfaRegex},
  meta::Regex as MetaRegex,
  util::iter::Searcher,
};
use std::{error, fmt, panic, sync::OnceLock};
use unicode_segmentation::UnicodeSegmentation;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
  reason: String,
}

impl Error {
  fn from_reason(reason: impl Into<String>) -> Self {
    Self {
      reason: reason.into(),
    }
  }

  fn is_prepared_artifact_alignment_error(&self) -> bool {
    matches!(
      self.reason.as_str(),
      PREPARED_ERROR_MISSING_ARTIFACT
        | PREPARED_ERROR_ARTIFACT_MISMATCH
        | PREPARED_ERROR_UNUSED_ARTIFACTS
    )
  }
}

impl fmt::Display for Error {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(&self.reason)
  }
}

impl error::Error for Error {}

const FANCY_BACKTRACK_LIMIT: usize = 1_000_000;
const FALLBACK_ALT_CHUNK_SIZE: usize = 128;
const FALLBACK_MIN_CONTEXT: usize = 256;
const FALLBACK_MAX_CONTEXT: usize = 8_192;
const PACKED_MATCH_FIELDS: usize = 3;
const PREPARED_MAGIC: &[u8; 8] = b"st-rx01\0";
const PREPARED_SCHEMA_VERSION: u8 = 1;
const PREPARED_KIND_META: u8 = 0;
const PREPARED_KIND_DENSE: u8 = 1;
const PREPARED_ARTIFACT_MAX_COUNT: usize = 2;
const PREPARED_DENSE_DFA_MAX_BYTES: usize = 1024 * 1024;
const PREPARED_DENSE_DETERMINIZE_MAX_BYTES: usize = 8 * 1024 * 1024;
const PREPARED_FINGERPRINT_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const PREPARED_FINGERPRINT_PRIME: u64 = 0x0000_0100_0000_01b3;
const PREPARED_ERROR_MISSING_ARTIFACT: &str = "Missing prepared regex artifact";
const PREPARED_ERROR_ARTIFACT_MISMATCH: &str =
  "Prepared regex artifact mismatch";
const PREPARED_ERROR_UNUSED_ARTIFACTS: &str = "Unused prepared regex artifacts";

fn span_error() -> Error {
  Error::from_reason("Match offsets are not a valid haystack span")
}

fn u32_overflow_error(label: &str, value: usize) -> Error {
  Error::from_reason(format!("{label} exceeds u32 range: {value}"))
}

fn usize_to_u32(label: &str, value: usize) -> Result<u32> {
  u32::try_from(value).map_err(|_| u32_overflow_error(label, value))
}

fn pattern_index_to_usize(pattern: u32) -> Result<usize> {
  usize::try_from(pattern).map_err(|_| {
    Error::from_reason(format!("Pattern index is not addressable: {pattern}"))
  })
}

fn build_fancy_regex(
  pattern: &str,
) -> std::result::Result<fancy_regex::Regex, String> {
  fancy_regex::RegexBuilder::new(pattern)
    .backtrack_limit(FANCY_BACKTRACK_LIMIT)
    .build()
    .map_err(|e| format!("{e}"))
}

/// Safe wrapper for fancy-regex calls. Historically
/// older fancy-regex versions could panic on certain
/// pattern/input combinations; the guard remains as
/// defence in depth and converts any panic or error
/// (e.g. backtracking-limit exceeded) to `None`.
/// Returns (start, end) byte positions.
fn safe_fancy_find(
  re: &fancy_regex::Regex,
  haystack: &str,
  pos: usize,
) -> Option<(usize, usize)> {
  safe_fancy_find_result(re, haystack, pos).ok().flatten()
}

fn safe_fancy_find_result(
  re: &fancy_regex::Regex,
  haystack: &str,
  pos: usize,
) -> std::result::Result<Option<(usize, usize)>, ()> {
  panic::catch_unwind(panic::AssertUnwindSafe(|| {
    re.find_from_pos(haystack, pos)
  }))
  .map_err(|_| ())?
  .map(|m| m.map(|m| (m.start(), m.end())))
  .map_err(|_| ())
}

fn meta_regex_can_parse(pattern: &str) -> bool {
  regex_syntax::Parser::new().parse(pattern).is_ok()
}

const fn next_char_pos(haystack: &str, pos: usize) -> usize {
  let next = pos.saturating_add(1);
  if next >= haystack.len() {
    next
  } else {
    haystack.ceil_char_boundary(next)
  }
}

const fn prev_char_pos(haystack: &str, pos: usize) -> usize {
  haystack.floor_char_boundary(pos.saturating_sub(1))
}

/// Options for constructing a `RegexSet`.
#[derive(bon::Builder, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
  #[builder(default)]
  pub whole_words: bool,
  #[builder(default = true)]
  pub unicode_boundaries: bool,
}

impl Default for Options {
  fn default() -> Self {
    Self::builder().build()
  }
}

/// A single match returned by search methods.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
  /// Index of the pattern that matched.
  pub pattern: u32,
  /// Start offset (UTF-16 code units).
  pub start: u32,
  /// End offset (exclusive, UTF-16 code units).
  pub end: u32,
}

// ─── UTF-16 offset translation ────────────────

/// UTF-16 length of the UTF-8 text between two match offsets.
///
/// Every scalar starts with exactly one non-continuation byte, and only
/// four-byte scalars need a surrogate pair.
fn byte_span_utf16_len(bytes: &[u8], start: usize, end: usize) -> Result<u32> {
  let span = bytes.get(start..end).ok_or_else(span_error)?;
  // Each character has one non-continuation byte; a four-byte character is a
  // surrogate pair. A slice has fewer than usize::MAX / 2 bytes, so the sum
  // cannot wrap.
  let units = span.iter().fold(0_usize, |units, byte| {
    units
      .wrapping_add(usize::from((*byte & 0xC0) != 0x80))
      .wrapping_add(usize::from(*byte >= 0xF0))
  });
  u32::try_from(units)
    .map_err(|_| Error::from_reason("UTF-16 offset exceeds u32 range"))
}

// ─── Word boundary verification ─────────────

fn is_word_char_unicode(ch: char) -> bool {
  ch.is_alphanumeric() || ch == '_'
}

const fn is_word_char_ascii(ch: char) -> bool {
  ch.is_ascii_alphanumeric() || ch == '_'
}

/// Check word boundary at a byte position.
fn check_word_boundary(haystack: &str, byte_pos: usize, unicode: bool) -> bool {
  let is_wc = if unicode {
    is_word_char_unicode
  } else {
    is_word_char_ascii
  };

  let before = if byte_pos == 0 {
    false
  } else {
    haystack
      .get(..byte_pos)
      .and_then(|prefix| prefix.chars().next_back())
      .is_some_and(is_wc)
  };
  let after = if byte_pos >= haystack.len() {
    false
  } else {
    haystack
      .get(byte_pos..)
      .and_then(|suffix| suffix.chars().next())
      .is_some_and(is_wc)
  };
  before != after
}

// ─── UAX#29 segmenter fallback ──────────────
//
// For scripts where is_alphanumeric() diverges
// from UAX#29 word boundaries (Thai, CJK, Lao,
// Khmer, Myanmar), pre-compute the boundary set
// using the unicode-segmentation crate. Only
// activated when the haystack actually contains
// these scripts.

/// Does the haystack contain any script that needs
/// UAX#29 segmentation?
fn needs_segmenter(haystack: &str) -> bool {
  // SIMD-optimized: pure ASCII never needs it.
  if haystack.is_ascii() {
    return false;
  }
  let mut rest = haystack;
  while let Some(wide) =
    wide_char_offset(rest.as_bytes()).and_then(|offset| rest.get(offset..))
  {
    let mut chars = wide.chars();
    if chars.next().is_some_and(char_needs_segmenter) {
      return true;
    }
    rest = chars.as_str();
  }
  false
}

/// Lead byte of the first character that takes three bytes. No shorter
/// character needs the segmenter.
const WIDE_LEAD: u8 = 0xE0;

/// Offset of the first character of three or more bytes. Whole blocks are
/// skipped first: this scan covers every non-ASCII haystack.
fn wide_char_offset(bytes: &[u8]) -> Option<usize> {
  const BLOCK: usize = 32;
  if bytes.first().is_some_and(|byte| *byte >= WIDE_LEAD) {
    return Some(0);
  }
  let skipped = bytes
    .as_chunks::<BLOCK>()
    .0
    .iter()
    .take_while(|block| {
      block.iter().fold(0, |max, byte| (*byte).max(max)) < WIDE_LEAD
    })
    .count()
    .saturating_mul(BLOCK);
  bytes
    .get(skipped..)?
    .iter()
    .position(|byte| *byte >= WIDE_LEAD)
    .map(|offset| skipped.saturating_add(offset))
}

const fn char_needs_segmenter(ch: char) -> bool {
  // Latin, Greek, Cyrillic and other alphabetic scripts sort below Thai.
  ch >= '\u{0E00}'
    && matches!(ch,
      '\u{0E00}'..='\u{0E7F}' // Thai
      | '\u{0E80}'..='\u{0EFF}' // Lao
      | '\u{1000}'..='\u{109F}' // Myanmar
      | '\u{1780}'..='\u{17FF}' // Khmer
      | '\u{3040}'..='\u{30FF}' // Hiragana and Katakana
      | '\u{3400}'..='\u{9FFF}' // CJK Ext A and Unified
      | '\u{AC00}'..='\u{D7AF}' // Hangul
      | '\u{20000}'..='\u{2FA1F}' // CJK Ext B+
    )
}

/// Bit set for O(1) word boundary lookups.
/// For a 34KB document: 547 u64 values = 4.3KB.
struct BoundaryBitSet {
  bits: Vec<u64>,
}

impl BoundaryBitSet {
  fn new(len: usize) -> Self {
    Self {
      bits: vec![0u64; len.div_ceil(64)],
    }
  }

  /// Word index and bit mask of a position.
  const fn slot(pos: usize) -> (usize, u64) {
    (pos >> 6, 1u64 << (pos & 63))
  }

  fn set(&mut self, pos: usize) {
    let (word, mask) = Self::slot(pos);
    if let Some(bits) = self.bits.get_mut(word) {
      *bits |= mask;
    }
  }

  fn contains(&self, pos: usize) -> bool {
    let (word, mask) = Self::slot(pos);
    self.bits.get(word).is_some_and(|bits| bits & mask != 0)
  }
}

/// Compute UAX#29 word boundaries as a bit set.
/// No sort needed: `unicode_word_indices` returns
/// positions in order. O(1) lookup per position.
fn compute_uax29_boundaries(haystack: &str) -> BoundaryBitSet {
  let mut bs = BoundaryBitSet::new(haystack.len().saturating_add(1));
  bs.set(0);
  bs.set(haystack.len());
  for (offset, word) in haystack.unicode_word_indices() {
    bs.set(offset);
    bs.set(offset.saturating_add(word.len()));
  }
  bs
}

/// Boundary checker: inline `is_alphanumeric` or
/// pre-computed UAX#29 bit set.
enum BoundaryMode {
  Inline { unicode: bool },
  Segmenter { bitset: BoundaryBitSet },
}

impl BoundaryMode {
  fn is_boundary(&self, haystack: &str, pos: usize) -> bool {
    match self {
      Self::Segmenter { bitset } => bitset.contains(pos),
      Self::Inline { unicode } => check_word_boundary(haystack, pos, *unicode),
    }
  }
}

/// Check if a pattern has internal `\b` or `\B`
/// (i.e., not at the edges). These cause DFA state
/// explosion when combined with large alternations
/// in a multi-pattern DFA.
fn has_internal_boundary(pattern: &str) -> bool {
  let mut in_class = false;
  let mut chars = pattern.chars();
  while let Some(ch) = chars.next() {
    match ch {
      '\\' => {
        if matches!(chars.next(), Some('b' | 'B')) && !in_class {
          return true;
        }
      }
      '[' => in_class = true,
      ']' => in_class = false,
      _ => {}
    }
  }
  false
}

/// Replace internal `\b` / `\B` with
/// `(?-u:\b)` / `(?-u:\B)` to prevent DFA state
/// explosion. Skips character classes where `\b`
/// means backspace.
fn ascii_internal_boundaries(pattern: &str) -> String {
  let mut result = String::with_capacity(pattern.len().saturating_add(32));
  let mut in_class = false;
  let mut chars = pattern.chars();
  while let Some(ch) = chars.next() {
    if ch == '\\' {
      match chars.next() {
        Some(next @ ('b' | 'B')) if !in_class => {
          result.push_str("(?-u:\\");
          result.push(next);
          result.push(')');
        }
        escaped => {
          result.push(ch);
          result.extend(escaped);
        }
      }
      continue;
    }
    match ch {
      '[' => in_class = true,
      ']' => in_class = false,
      _ => {}
    }
    result.push(ch);
  }
  result
}

/// Check if a pattern contains any non-ASCII bytes.
/// When true, internal `\b` cannot be safely replaced
/// with `(?-u:\b)` because ASCII word boundaries
/// don't recognise non-ASCII word characters (é, ü,
/// etc.), causing false negatives.
const fn has_non_ascii(pattern: &str) -> bool {
  !pattern.is_ascii()
}

/// Is the text between the brackets of a character class word-like?
fn class_body_is_word_like(inner: &str) -> bool {
  !inner.starts_with('^')
    && inner
      .chars()
      .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

fn starts_with_word_like_token(s: &str) -> bool {
  if s.starts_with("\\w") || s.starts_with("\\d") {
    return true;
  }
  if s.starts_with("\\p{L}")
    || s.starts_with("\\p{N}")
    || s.starts_with("\\p{Alphabetic}")
    || s.starts_with("\\p{Numeric}")
    || s.starts_with("\\p{Letter}")
    || s.starts_with("\\p{Number}")
  {
    return true;
  }
  if s
    .chars()
    .next()
    .is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
  {
    return true;
  }
  s.strip_prefix('[')
    .and_then(|class| class.split_once(']'))
    .is_some_and(|(inner, _)| class_body_is_word_like(inner))
}

fn strip_trailing_quantifier(s: &str) -> &str {
  if let Some(stripped) = s.strip_suffix(['?', '+', '*']) {
    return stripped;
  }

  match s
    .strip_suffix('}')
    .and_then(|counted| counted.rsplit_once('{'))
  {
    Some((repeated, quantifier))
      if quantifier
        .chars()
        .all(|ch| ch.is_ascii_digit() || ch == ',') =>
    {
      repeated
    }
    _ => s,
  }
}

fn ends_with_word_like_token(s: &str) -> bool {
  let s = strip_trailing_quantifier(s);
  if s.ends_with("\\w") || s.ends_with("\\d") {
    return true;
  }
  if s.ends_with("\\p{L}")
    || s.ends_with("\\p{N}")
    || s.ends_with("\\p{Alphabetic}")
    || s.ends_with("\\p{Numeric}")
    || s.ends_with("\\p{Letter}")
    || s.ends_with("\\p{Number}")
  {
    return true;
  }
  if s
    .chars()
    .next_back()
    .is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
  {
    return true;
  }
  s.strip_suffix(']')
    .and_then(|class| class.rsplit_once('['))
    .is_some_and(|(_, inner)| class_body_is_word_like(inner))
}

const LEADING_NOT_WORD: &str = "(?<!\\w)";
const TRAILING_NOT_WORD: &str = "(?!\\w)";

/// Strip leading/trailing `\b` or `\B` from a
/// pattern string.
fn strip_edge_boundaries(pattern: &str) -> (String, EdgeBoundaries) {
  let mut core = pattern;
  let mut eb = EdgeBoundaries::default();

  // Leading \b or \B
  if let Some(rest) = core.strip_prefix("\\b") {
    eb.leading.boundary = true;
    core = rest;
  } else if let Some(rest) = core.strip_prefix("\\B") {
    eb.leading.non_boundary = true;
    core = rest;
  }

  // Trailing \b or \B. Count the backslashes before it:
  // even = boundary, odd = the backslash is itself escaped.
  let trailing_b = core.strip_suffix("\\b");
  if let Some(rest) = trailing_b.or_else(|| core.strip_suffix("\\B"))
    && rest
      .bytes()
      .rev()
      .take_while(|byte| *byte == b'\\')
      .count()
      .is_multiple_of(2)
  {
    if trailing_b.is_some() {
      eb.trailing.boundary = true;
    } else {
      eb.trailing.non_boundary = true;
    }
    core = rest;
  }

  if let Some(rest) = core.strip_prefix(LEADING_NOT_WORD)
    && starts_with_word_like_token(rest)
  {
    eb.leading.boundary = true;
    core = rest;
  }

  if let Some(rest) = core.strip_suffix(TRAILING_NOT_WORD)
    && ends_with_word_like_token(rest)
  {
    eb.trailing.boundary = true;
    core = rest;
  }

  (core.to_string(), eb)
}

/// Boundary assertions stripped from one edge of a pattern. A pattern can
/// carry both kinds, in which case no position satisfies the edge.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct EdgeCheck {
  /// `\b`
  boundary: bool,
  /// `\B`
  non_boundary: bool,
}

impl EdgeCheck {
  const fn has_any(self) -> bool {
    self.boundary || self.non_boundary
  }

  fn accepts(self, haystack: &str, pos: usize, mode: &BoundaryMode) -> bool {
    if !self.has_any() {
      return true;
    }
    if mode.is_boundary(haystack, pos) {
      !self.non_boundary
    } else {
      !self.boundary
    }
  }
}

#[derive(Default, Clone, Copy)]
struct EdgeBoundaries {
  leading: EdgeCheck,
  trailing: EdgeCheck,
}

impl EdgeBoundaries {
  const fn has_any(self) -> bool {
    self.leading.has_any() || self.trailing.has_any()
  }

  fn check_with_mode(
    self,
    haystack: &str,
    start: usize,
    end: usize,
    mode: &BoundaryMode,
  ) -> bool {
    self.leading.accepts(haystack, start, mode)
      && self.trailing.accepts(haystack, end, mode)
  }
}

// ─── Inline lookaround checks ────────────────

enum Verifier {
  None,
  Inline(InlineCheck),
  Complex(fancy_regex::Regex),
}

struct InlineCheck {
  pre: Option<CharCheck>,
  post: Option<CharCheck>,
}

enum CharClass {
  Digit,
  WordChar,
  Whitespace,
  Alpha,
  Numeric,
  AsciiLowercase,
  AsciiUppercase,
  Lowercase,
  Uppercase,
  /// Small character set expanded at construction
  /// time. Sorted for binary search.
  CharSet(Vec<char>),
  Regex(regex::Regex),
}

impl CharClass {
  fn matches_char(&self, ch: char) -> bool {
    match self {
      Self::Digit | Self::Numeric => ch.is_numeric(),
      Self::WordChar => {
        ch.is_alphanumeric()
          || ch == '_'
          || ch == '\u{200C}'
          || ch == '\u{200D}'
      }
      Self::Whitespace => ch.is_whitespace(),
      Self::Alpha => ch.is_alphabetic(),
      Self::AsciiLowercase => ch.is_ascii_lowercase(),
      Self::AsciiUppercase => ch.is_ascii_uppercase(),
      Self::Lowercase => ch.is_lowercase(),
      Self::Uppercase => ch.is_uppercase(),
      Self::CharSet(set) => set.binary_search(&ch).is_ok(),
      Self::Regex(re) => {
        let mut buf = [0u8; 4];
        re.is_match(ch.encode_utf8(&mut buf))
      }
    }
  }

  fn from_str(s: &str) -> std::result::Result<Self, String> {
    match s {
      "\\d" | "[0-9]" => Ok(Self::Digit),
      "\\w" | "[a-zA-Z0-9_]" => Ok(Self::WordChar),
      "\\s" | "[\\t\\n\\r ]" => Ok(Self::Whitespace),
      "\\p{L}" | "\\p{Alphabetic}" | "\\p{Letter}" => Ok(Self::Alpha),
      "\\p{N}" | "\\p{Numeric}" | "\\p{Number}" => Ok(Self::Numeric),
      "[a-z]" => Ok(Self::AsciiLowercase),
      "[A-Z]" => Ok(Self::AsciiUppercase),
      "\\p{Ll}" | "\\p{Lowercase}" => Ok(Self::Lowercase),
      "\\p{Lu}" | "\\p{Uppercase}" => Ok(Self::Uppercase),
      _ => {
        // Try expanding a simple bracket expression
        // into a sorted char set for O(log n) lookup
        // instead of a full regex engine call.
        if let Some(chars) = expand_bracket_expr(s) {
          return Ok(Self::CharSet(chars));
        }
        let re = regex::Regex::new(s).map_err(|e| format!("{e}"))?;
        Ok(Self::Regex(re))
      }
    }
  }
}

/// Largest character set expanded for binary search.
const MAX_EXPANDED_CLASS_CHARS: usize = 256;

/// Try to expand a bracket expression like `[a-zA-Z]`
/// into a sorted `Vec<char>`. Returns `None` if the
/// expression is too complex or too large (> 256 chars).
/// Only handles ASCII ranges and literal chars.
fn expand_bracket_expr(s: &str) -> Option<Vec<char>> {
  let inner = s.strip_prefix('[')?.strip_suffix(']')?;
  // Reject negated classes — [^...] must go through
  // the full regex engine for correct semantics.
  // Also reject nested brackets, escapes, non-ASCII.
  if inner.is_empty()
    || !inner.is_ascii()
    || inner.starts_with('^')
    || inner.contains('[')
    || inner.contains(']')
    || inner.contains('\\')
  {
    return None;
  }
  let mut chars: Vec<char> = Vec::new();
  let mut rest = inner.as_bytes();
  // Note: a trailing `-` (e.g. `[a-z-]`) has no upper
  // bound after it, so it falls through to the literal
  // branch. This matches regex crate semantics.
  loop {
    let (range, tail) = match rest {
      [] => break,
      [lo, b'-', hi, tail @ ..] => (*lo..=*hi, tail),
      [literal, tail @ ..] => (*literal..=*literal, tail),
    };
    if range.is_empty()
      || chars.len().saturating_add(range.len()) > MAX_EXPANDED_CLASS_CHARS
    {
      return None;
    }
    chars.extend(range.map(char::from));
    rest = tail;
  }
  chars.sort_unstable();
  chars.dedup();
  Some(chars)
}

struct CharCheck {
  class: CharClass,
  negated: bool,
}

impl CharCheck {
  fn test(&self, haystack: &str, pos: usize) -> bool {
    if pos >= haystack.len() {
      return self.negated;
    }
    let Some(ch) = haystack.get(pos..).and_then(|value| value.chars().next())
    else {
      return self.negated;
    };
    let matches = self.class.matches_char(ch);
    if self.negated { !matches } else { matches }
  }

  fn test_before(&self, haystack: &str, pos: usize) -> bool {
    if pos == 0 {
      return self.negated;
    }
    let Some(ch) = haystack
      .get(..pos)
      .and_then(|value| value.chars().next_back())
    else {
      return self.negated;
    };
    let matches = self.class.matches_char(ch);
    if self.negated { !matches } else { matches }
  }
}

// ─── Lookaround parsing ──────────────────────

fn has_lookaround(pattern: &str) -> bool {
  pattern.contains("(?=")
    || pattern.contains("(?!")
    || pattern.contains("(?<=")
    || pattern.contains("(?<!")
}

fn extract_leading_lookbehind(pattern: &str) -> Option<(String, bool, String)> {
  let negated = pattern.starts_with("(?<!");
  if !negated && !pattern.starts_with("(?<=") {
    return None;
  }
  let (group, rest) = split_group(pattern)?;
  let content = group
    .strip_prefix(if negated { "(?<!" } else { "(?<=" })?
    .strip_suffix(')')?;
  Some((content.to_string(), negated, rest.to_string()))
}

fn extract_trailing_lookahead(pattern: &str) -> Option<(String, String, bool)> {
  let (rest, group) = split_last_lookahead(pattern)?;
  let negated = group.starts_with("(?!");
  let content = group
    .strip_prefix(if negated { "(?!" } else { "(?=" })?
    .strip_suffix(')')?;
  Some((rest.to_string(), content.to_string(), negated))
}

fn is_simple_char_class(content: &str) -> bool {
  !content.contains('*')
    && !content.contains('+')
    && !content.contains('?')
    && !content.contains('{')
    && !content.contains('|')
    && !content.contains('(')
    && CharClass::from_str(content).is_ok()
}

fn build_verifier(
  pattern: &str,
) -> std::result::Result<(String, Verifier), String> {
  if !has_lookaround(pattern) {
    return Ok((pattern.to_string(), Verifier::None));
  }

  let mut core = pattern.to_string();
  let mut pre: Option<CharCheck> = None;
  let mut post: Option<CharCheck> = None;

  if let Some((content, negated, rest)) = extract_leading_lookbehind(&core)
    && is_simple_char_class(&content)
  {
    let class = CharClass::from_str(&content)?;
    pre = Some(CharCheck { class, negated });
    core = rest;
  }

  if let Some((rest, content, negated)) = extract_trailing_lookahead(&core)
    && is_simple_char_class(&content)
  {
    let class = CharClass::from_str(&content)?;
    post = Some(CharCheck { class, negated });
    core = rest;
  }

  if !has_lookaround(&core) && (pre.is_some() || post.is_some()) {
    return Ok((core, Verifier::Inline(InlineCheck { pre, post })));
  }

  // Complex lookaround → fancy-regex fallback.
  // ascii_boundary_for_fancy() expresses ASCII \b
  // as lookaround on [a-zA-Z0-9_].
  let core_stripped = strip_lookaround_str(pattern);
  let fancy_pat = ascii_boundary_for_fancy(pattern);
  let verifier = build_fancy_regex(&fancy_pat)?;

  Ok((core_stripped, Verifier::Complex(verifier)))
}

impl Verifier {
  fn check(&self, haystack: &str, start: usize, end: usize) -> bool {
    match self {
      Self::None => true,
      Self::Inline(ic) => {
        ic.pre
          .as_ref()
          .is_none_or(|pre| pre.test_before(haystack, start))
          && ic.post.as_ref().is_none_or(|post| post.test(haystack, end))
      }
      Self::Complex(re) => {
        // Assertions can inspect arbitrarily distant context, including
        // the true start and end of the input.
        safe_fancy_find(re, haystack, start).is_some_and(|(s, _)| s == start)
      }
    }
  }
}

// ─── String helpers ───────────────────────────

fn strip_lookaround_str(pattern: &str) -> String {
  let mut core = pattern;
  while (core.starts_with("(?<=") || core.starts_with("(?<!"))
    && let Some((_, rest)) = split_group(core)
  {
    core = rest;
  }
  while let Some((rest, _)) = split_last_lookahead(core.trim_end()) {
    core = rest;
  }
  core.to_string()
}

/// Remove `\b`, `\B` and lookaround groups, keeping everything a match consumes.
fn strip_fallback_candidate_str(pattern: &str) -> String {
  let mut result = String::with_capacity(pattern.len());
  let mut in_class = false;
  let mut rest = pattern;

  loop {
    if !in_class
      && is_lookaround(rest)
      && let Some((_, after)) = split_group(rest)
    {
      rest = after;
      continue;
    }
    let mut chars = rest.chars();
    let Some(ch) = chars.next() else {
      break;
    };
    if ch == '\\' {
      let escaped = chars.next();
      if in_class || !matches!(escaped, Some('b' | 'B')) {
        result.push(ch);
        result.extend(escaped);
      }
    } else {
      match ch {
        '[' => in_class = true,
        ']' => in_class = false,
        _ => {}
      }
      result.push(ch);
    }
    rest = chars.as_str();
  }

  result
}

/// The alternatives of one non-capturing group and the pattern around them.
struct SplitAlternation<'a> {
  before: &'a str,
  alternatives: Vec<String>,
  after: &'a str,
}

fn split_large_alternation(
  pattern: &str,
  chunk_size: usize,
) -> Option<Vec<String>> {
  let mut best: Option<SplitAlternation<'_>> = None;
  let mut in_class = false;
  let mut rest = pattern;

  loop {
    if !in_class
      && is_negative_lookaround(rest)
      && let Some((_, after)) = split_group(rest)
    {
      rest = after;
      continue;
    }
    if !in_class
      && let Some(body) = rest.strip_prefix("(?:")
      && let Some((group, _)) = split_group(rest)
    {
      let inner = group.strip_prefix("(?:")?.strip_suffix(')')?;
      let alternatives = split_top_level_alternatives(inner);
      if alternatives.len() > chunk_size
        && best
          .as_ref()
          .is_none_or(|best| alternatives.len() > best.alternatives.len())
      {
        let body_start = pattern.len().checked_sub(body.len())?;
        best = Some(SplitAlternation {
          before: pattern.get(..body_start)?,
          alternatives,
          after: body.get(inner.len()..)?,
        });
      }
      rest = body;
      continue;
    }
    let mut chars = rest.chars();
    match chars.next() {
      None => break,
      Some('\\') => _ = chars.next(),
      Some('[') => in_class = true,
      Some(']') => in_class = false,
      Some(_) => {}
    }
    rest = chars.as_str();
  }

  let SplitAlternation {
    before,
    alternatives,
    after,
  } = best?;
  Some(
    alternatives
      .chunks(chunk_size)
      .map(|chunk| format!("{before}{}{after}", chunk.join("|")))
      .collect(),
  )
}

fn split_top_level_alternatives(s: &str) -> Vec<String> {
  let mut out = Vec::new();
  let mut current = String::new();
  let mut depth = 0i32;
  let mut in_class = false;
  let mut chars = s.chars();

  while let Some(ch) = chars.next() {
    match ch {
      '\\' => {
        current.push(ch);
        current.extend(chars.next());
        continue;
      }
      '[' => in_class = true,
      ']' => in_class = false,
      '(' if !in_class => depth = depth.saturating_add(1),
      ')' if !in_class => depth = depth.saturating_sub(1),
      '|' if !in_class && depth == 0 => {
        out.push(std::mem::take(&mut current));
        continue;
      }
      _ => {}
    }
    current.push(ch);
  }

  out.push(current);
  out
}

fn is_lookaround(s: &str) -> bool {
  s.starts_with("(?=") || s.starts_with("(?<=") || is_negative_lookaround(s)
}

fn is_negative_lookaround(s: &str) -> bool {
  s.starts_with("(?!") || s.starts_with("(?<!")
}

/// Split text that starts with `(` after the matching `)`.
fn split_group(s: &str) -> Option<(&str, &str)> {
  let mut depth = 0i32;
  let mut escaped = false;
  let mut in_class = false;
  for (index, byte) in s.bytes().enumerate() {
    if escaped {
      escaped = false;
      continue;
    }
    match byte {
      b'\\' => escaped = true,
      b'[' => in_class = true,
      b']' => in_class = false,
      b'(' if !in_class => depth = depth.saturating_add(1),
      b')' if !in_class => {
        depth = depth.saturating_sub(1);
        if depth == 0 {
          return s.split_at_checked(index.saturating_add(1));
        }
      }
      _ => {}
    }
  }
  None
}

/// Split off the lookahead that ends the pattern, if one does.
fn split_last_lookahead(s: &str) -> Option<(&str, &str)> {
  if !s.ends_with(')') {
    return None;
  }
  let mut depth = 0i32;
  for (index, byte) in s.bytes().enumerate().rev() {
    match byte {
      b')' => depth = depth.saturating_add(1),
      b'(' => {
        depth = depth.saturating_sub(1);
        if depth == 0 {
          return s.split_at_checked(index).filter(|(_, group)| {
            group.starts_with("(?=") || group.starts_with("(?!")
          });
        }
      }
      _ => {}
    }
  }
  None
}

const W: &str = "[a-zA-Z0-9_]";

fn ascii_boundary_for_fancy(s: &str) -> String {
  let b = format!("(?:(?<={W})(?!{W})|(?<!{W})(?={W}))");
  let big_b = format!("(?:(?<={W})(?={W})|(?<!{W})(?!{W}))");
  s.replace("(?-u:\\b)", &b).replace("(?-u:\\B)", &big_b)
}

fn restore_edge_boundaries(
  pattern: &str,
  boundaries: EdgeBoundaries,
) -> String {
  let mut restored = String::with_capacity(pattern.len().saturating_add(4));
  if boundaries.leading.boundary {
    restored.push_str("\\b");
  }
  if boundaries.leading.non_boundary {
    restored.push_str("\\B");
  }
  restored.push_str(pattern);
  if boundaries.trailing.boundary {
    restored.push_str("\\b");
  }
  if boundaries.trailing.non_boundary {
    restored.push_str("\\B");
  }
  restored
}

// ─── Match checking ─────────────────────────

enum Rejection {
  Boundary,
  Verifier,
}

fn check_match(
  haystack: &str,
  start: usize,
  end: usize,
  pi: &PatternInfo,
  mode: &BoundaryMode,
) -> std::result::Result<(), Rejection> {
  if pi.boundaries.has_any()
    && !pi.boundaries.check_with_mode(haystack, start, end, mode)
  {
    return Err(Rejection::Boundary);
  }
  if !pi.verifier.check(haystack, start, end) {
    return Err(Rejection::Verifier);
  }
  // Internal \b was replaced with (?-u:\b) in the
  // multi-DFA. Verify the match against the individual
  // pattern which has the original Unicode \b.
  if pi.has_internal_b {
    let Some(individual) = &pi.individual else {
      return Err(Rejection::Verifier);
    };
    let input = Input::new(haystack).range(start..);
    match individual.find(input) {
      Some(m) if m.start() == start && m.end() == end => Ok(()),
      _ => Err(Rejection::Verifier),
    }
  } else {
    Ok(())
  }
}

/// Try the fancy-regex fallback after a verifier
/// rejection. Returns `Some((start, end))` if fancy-regex
/// found a valid backtracked match at the DFA's start
/// position that also passes boundary and internal-\b
/// checks.
fn try_fancy_fallback(
  pi: &PatternInfo,
  haystack: &str,
  dfa_start: usize,
  mode: &BoundaryMode,
) -> Option<(usize, usize)> {
  let re = pi.fancy_fallback.as_ref()?;
  let (s, e) = safe_fancy_find(re, haystack, dfa_start)?;
  if s != dfa_start {
    return None;
  }
  if pi.boundaries.has_any()
    && !pi.boundaries.check_with_mode(haystack, s, e, mode)
  {
    return None;
  }
  // Verify Unicode \b at start. pi.individual has
  // no lookahead so it greedily overshoots past the
  // backtracked end. Start-only check suffices.
  if pi.has_internal_b {
    let individual = pi.individual.as_ref()?;
    let inp = Input::new(haystack).range(s..);
    individual.find(inp).filter(|im| im.start() == s)?;
  }
  Some((s, e))
}

fn try_shorter_verified_match(
  pi: &PatternInfo,
  haystack: &str,
  start: usize,
  end: usize,
  mode: &BoundaryMode,
) -> Option<(usize, usize)> {
  if !matches!(pi.verifier, Verifier::Inline(_)) {
    return None;
  }

  let mut candidate_end = prev_char_pos(haystack, end);
  let individual = pi.individual.as_ref()?;
  while candidate_end > start {
    let input = Input::new(haystack)
      .range(start..candidate_end)
      .anchored(Anchored::Yes);
    if let Some(m) = individual.find(input) {
      let boundary_ok = !pi.boundaries.has_any()
        || pi
          .boundaries
          .check_with_mode(haystack, start, candidate_end, mode);
      if m.start() == start
        && m.end() == candidate_end
        && boundary_ok
        && pi.verifier.check(haystack, start, candidate_end)
      {
        return Some((start, candidate_end));
      }
    }
    candidate_end = prev_char_pos(haystack, candidate_end);
  }

  None
}

fn try_verifier_fallback(
  pi: &PatternInfo,
  haystack: &str,
  start: usize,
  end: usize,
  mode: &BoundaryMode,
) -> Option<(usize, usize)> {
  // Backtracking can change the end, never the leading boundary.
  if !pi.boundaries.leading.accepts(haystack, start, mode) {
    return None;
  }
  try_fancy_fallback(pi, haystack, start, mode)
    .or_else(|| try_shorter_verified_match(pi, haystack, start, end, mode))
}

fn verify_fallback_at(
  fb: &FallbackPattern,
  haystack: &str,
  start: usize,
  candidate_end: usize,
  mode: &BoundaryMode,
) -> Option<RawMatch> {
  let ctx_start =
    haystack.floor_char_boundary(start.saturating_sub(fb.context));
  let ctx_end =
    haystack.ceil_char_boundary(candidate_end.saturating_add(fb.context));
  let window = haystack.get(ctx_start..ctx_end)?;
  let offset = start.checked_sub(ctx_start)?;
  let (ms, me) = safe_fancy_find(&fb.regex, window, offset)?;
  if ms != offset {
    return None;
  }
  let me = ctx_start.checked_add(me)?;
  fb.boundaries
    .check_with_mode(haystack, start, me, mode)
    .then_some((fb.original_index, start, me))
}

// ─── Engine ───────────────────────────────────

struct PatternInfo {
  original_index: u32,
  verifier: Verifier,
  boundaries: EdgeBoundaries,
  individual: Option<MetaRegex>,
  /// Pattern had internal `\b`/`\B` replaced with
  /// `(?-u:\b)` in the multi-DFA. Matches must be
  /// verified against `individual` (which has the
  /// original Unicode `\b`).
  has_internal_b: bool,
  /// Full pattern with lookaround for backtracking
  /// fallback. When the DFA finds a greedy match
  /// that the inline verifier rejects (e.g., `\s*`
  /// overshoots past a valid match and the trailing
  /// lookahead fails), fancy-regex can backtrack
  /// the quantifier to find the shorter valid match.
  fancy_fallback: Option<fancy_regex::Regex>,
}

struct FallbackPattern {
  original_index: u32,
  regex: fancy_regex::Regex,
  boundaries: EdgeBoundaries,
  candidate: Option<MetaRegex>,
  context: usize,
}

fn fallback_matches(
  fb: &FallbackPattern,
  haystack: &str,
  mode: &BoundaryMode,
) -> bool {
  let mut pos = 0;
  while pos <= haystack.len() {
    if let Some(ref candidate) = fb.candidate {
      let input = Input::new(haystack).range(pos..);
      let Some(m) = candidate.find(input) else {
        break;
      };
      if verify_fallback_at(fb, haystack, m.start(), m.end(), mode).is_some() {
        return true;
      }
      pos = next_char_pos(haystack, m.start());
      continue;
    }

    match safe_fancy_find_result(&fb.regex, haystack, pos) {
      Ok(Some((ms, me))) => {
        let passes = !fb.boundaries.has_any()
          || fb.boundaries.check_with_mode(haystack, ms, me, mode);
        if passes {
          return true;
        }
        pos = next_char_pos(haystack, ms);
      }
      Ok(None) => break,
      Err(()) => pos = next_char_pos(haystack, pos),
    }
  }
  false
}

// The extractor bounds both expansion and literal size, preserving branch
// order. It drops assertions and may emit prefixes, neither of which can
// stand in for a complete match.
fn exact_alternatives(source: &str) -> Option<regex_syntax::hir::literal::Seq> {
  let hir = regex_syntax::parse(source).ok()?;
  let properties = hir.properties();
  let maximum = properties.maximum_len()?;
  if !properties.look_set().is_empty()
    || properties.minimum_len() == Some(maximum)
  {
    return None;
  }
  let literals = regex_syntax::hir::literal::Extractor::new().extract(&hir);
  literals.is_exact().then_some(literals)
}

fn verified_presence(
  retry: impl Fn(usize, usize) -> bool,
  regex: &MetaRegex,
  pi: &PatternInfo,
  haystack: &str,
  mode: &BoundaryMode,
) -> bool {
  let mut pos = 0;
  while pos <= haystack.len() {
    let Some(m) = regex.find(Input::new(haystack).range(pos..)) else {
      break;
    };
    match check_match(haystack, m.start(), m.end(), pi, mode) {
      Ok(()) => return true,
      Err(_) if retry(m.start(), m.end()) => return true,
      Err(_) => pos = next_char_pos(haystack, m.start()),
    }
  }
  false
}

/// A verified match: (original pattern index,
/// byte start, byte end).
type RawMatch = (u32, usize, usize);

enum MultiRegex {
  Meta(MetaRegex),
  Dense(Box<DfaRegex>),
}

impl MultiRegex {
  fn find(&self, input: Input<'_>) -> Option<AutomataMatch> {
    match self {
      Self::Meta(re) => re.find(input),
      Self::Dense(re) => re.find(input),
    }
  }

  fn any_match(
    &self,
    haystack: &str,
    mut predicate: impl FnMut(AutomataMatch) -> bool,
  ) -> bool {
    match self {
      Self::Meta(re) => {
        for m in re.find_iter(haystack) {
          if predicate(m) {
            return true;
          }
        }
      }
      Self::Dense(re) => {
        for m in re.find_iter(haystack) {
          if predicate(m) {
            return true;
          }
        }
      }
    }
    false
  }
}

#[derive(Debug)]
struct PreparedMultiArtifact {
  fingerprint: u64,
  kind: PreparedMultiKind,
}

#[derive(Debug)]
enum PreparedMultiKind {
  Meta,
  Dense { forward: Vec<u8>, reverse: Vec<u8> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FastProbeMode {
  OptimisticLoad,
  Verified,
}

enum PreparedMode {
  None,
  Capture {
    artifacts: Vec<PreparedMultiArtifact>,
  },
  Load {
    artifacts: Vec<PreparedMultiArtifact>,
    next: usize,
    fast_probe: FastProbeMode,
  },
}

impl PreparedMode {
  const fn uses_optimistic_fast_probe(&self) -> bool {
    matches!(
      self,
      Self::Load {
        fast_probe: FastProbeMode::OptimisticLoad,
        ..
      }
    )
  }

  fn decode_with_fast_probe(
    bytes: &[u8],
    fast_probe: FastProbeMode,
  ) -> Result<Self> {
    let artifacts = decode_prepared_artifacts(bytes)?;
    Ok(Self::Load {
      artifacts,
      next: 0,
      fast_probe,
    })
  }

  fn finish(self) -> Result<Vec<u8>> {
    match self {
      Self::None => Ok(Vec::new()),
      Self::Capture { artifacts } => encode_prepared_artifacts(&artifacts),
      Self::Load {
        artifacts, next, ..
      } => {
        if next == artifacts.len() {
          return Ok(Vec::new());
        }
        Err(Error::from_reason(PREPARED_ERROR_UNUSED_ARTIFACTS))
      }
    }
  }

  fn next_loaded(
    &mut self,
    fingerprint: u64,
    expected_pattern_count: usize,
  ) -> Result<Option<MultiRegex>> {
    let Self::Load {
      artifacts, next, ..
    } = self
    else {
      return Ok(None);
    };
    let artifact = artifacts
      .get(*next)
      .ok_or_else(|| Error::from_reason(PREPARED_ERROR_MISSING_ARTIFACT))?;
    if artifact.fingerprint != fingerprint {
      return Err(Error::from_reason(PREPARED_ERROR_ARTIFACT_MISMATCH));
    }
    *next = next.saturating_add(1);
    match &artifact.kind {
      PreparedMultiKind::Meta => Ok(None),
      PreparedMultiKind::Dense { forward, reverse } => {
        dense_regex_from_bytes(forward, reverse, expected_pattern_count)
          .map(Some)
      }
    }
  }

  fn push_captured(&mut self, artifact: PreparedMultiArtifact) {
    if let Self::Capture { artifacts } = self {
      artifacts.push(artifact);
    }
  }
}

fn can_skip_individual_fast_probe(
  prepared: &PreparedMode,
  needs_slow: bool,
  core: &str,
) -> bool {
  !needs_slow
    && prepared.uses_optimistic_fast_probe()
    && meta_regex_can_parse(core)
}

fn build_prepared_multi(
  cores: &[String],
  prepared: &mut PreparedMode,
) -> Result<Option<MultiRegex>> {
  if cores.is_empty() {
    return Ok(None);
  }

  let fingerprint = prepared_fingerprint(cores)?;
  if let Some(loaded) = prepared.next_loaded(fingerprint, cores.len())? {
    return Ok(Some(loaded));
  }

  let refs: Vec<&str> = cores.iter().map(String::as_str).collect();
  let meta = MetaRegex::new_many(&refs)
    .map(MultiRegex::Meta)
    .map_err(|e| Error::from_reason(format!("{e}")))?;

  if !matches!(prepared, PreparedMode::Capture { .. }) {
    return Ok(Some(meta));
  }

  let kind = build_serializable_dense_regex(&refs).map_or(
    PreparedMultiKind::Meta,
    |dense| PreparedMultiKind::Dense {
      forward: serialize_dense_dfa(dense.forward()),
      reverse: serialize_dense_dfa(dense.reverse()),
    },
  );
  prepared.push_captured(PreparedMultiArtifact { fingerprint, kind });
  Ok(Some(meta))
}

fn build_serializable_dense_regex(patterns: &[&str]) -> Result<DfaRegex> {
  DfaRegex::builder()
    .dense(
      dense::Config::new()
        .dfa_size_limit(Some(PREPARED_DENSE_DFA_MAX_BYTES))
        .determinize_size_limit(Some(PREPARED_DENSE_DETERMINIZE_MAX_BYTES)),
    )
    .build_many(patterns)
    .map_err(|e| Error::from_reason(format!("{e}")))
}

fn serialize_dense_dfa(dfa: &dense::DFA<Vec<u32>>) -> Vec<u8> {
  let (mut bytes, pad) = dfa.to_bytes_native_endian();
  bytes.split_off(pad)
}

fn dense_regex_from_bytes(
  forward: &[u8],
  reverse: &[u8],
  expected_pattern_count: usize,
) -> Result<MultiRegex> {
  let forward_dfa = dense_dfa_from_bytes(forward)?;
  let reverse_dfa = dense_dfa_from_bytes(reverse)?;
  if forward_dfa.pattern_len() != expected_pattern_count
    || reverse_dfa.pattern_len() != expected_pattern_count
  {
    return Err(Error::from_reason("Prepared regex artifact mismatch"));
  }
  Ok(MultiRegex::Dense(Box::new(
    DfaRegex::builder().build_from_dfas(forward_dfa, reverse_dfa),
  )))
}

/// Copy the bytes to `u32` alignment, which the DFA decoder requires.
fn dense_dfa_from_bytes(bytes: &[u8]) -> Result<dense::DFA<Vec<u32>>> {
  let mut storage: Vec<u8> =
    Vec::with_capacity(bytes.len().saturating_add(align_of::<u32>()));
  let pad = storage.as_ptr().align_offset(align_of::<u32>());
  storage.resize(pad, 0);
  storage.extend_from_slice(bytes);
  let payload = storage
    .get(pad..)
    .ok_or_else(|| Error::from_reason("Invalid prepared regex alignment"))?;
  dense::DFA::from_bytes(payload)
    .map(|(dfa, _)| dfa.to_owned())
    .map_err(|e| Error::from_reason(format!("Invalid prepared regex: {e}")))
}

fn encode_prepared_artifacts(
  artifacts: &[PreparedMultiArtifact],
) -> Result<Vec<u8>> {
  let mut out = Vec::new();
  out.extend_from_slice(PREPARED_MAGIC);
  out.push(PREPARED_SCHEMA_VERSION);
  write_u32(
    &mut out,
    usize_to_u32("Prepared regex artifact count", artifacts.len())?,
  );
  for artifact in artifacts {
    write_u64(&mut out, artifact.fingerprint);
    match &artifact.kind {
      PreparedMultiKind::Meta => {
        out.push(PREPARED_KIND_META);
        write_u32(&mut out, 0);
        write_u32(&mut out, 0);
      }
      PreparedMultiKind::Dense { forward, reverse } => {
        out.push(PREPARED_KIND_DENSE);
        write_u32(
          &mut out,
          usize_to_u32("Prepared regex forward byte length", forward.len())?,
        );
        write_u32(
          &mut out,
          usize_to_u32("Prepared regex reverse byte length", reverse.len())?,
        );
        out.extend_from_slice(forward);
        out.extend_from_slice(reverse);
      }
    }
  }
  Ok(out)
}

fn decode_prepared_artifacts(
  bytes: &[u8],
) -> Result<Vec<PreparedMultiArtifact>> {
  let mut pos = 0;
  let magic = read_exact(bytes, &mut pos, PREPARED_MAGIC.len())?;
  if magic != PREPARED_MAGIC {
    return Err(Error::from_reason("Invalid prepared regex artifact"));
  }
  let version = read_u8(bytes, &mut pos)?;
  if version != PREPARED_SCHEMA_VERSION {
    return Err(Error::from_reason("Unsupported prepared regex artifact"));
  }
  let count = read_u32(bytes, &mut pos)?;
  let count = usize::try_from(count).map_err(|_| {
    Error::from_reason("Prepared regex artifact count is not addressable")
  })?;
  if count > PREPARED_ARTIFACT_MAX_COUNT {
    return Err(Error::from_reason(
      "Prepared regex artifact count is too large",
    ));
  }
  let mut artifacts = Vec::with_capacity(count);
  for _ in 0..count {
    let fingerprint = read_u64(bytes, &mut pos)?;
    let kind = read_u8(bytes, &mut pos)?;
    let forward_len =
      usize::try_from(read_u32(bytes, &mut pos)?).map_err(|_| {
        Error::from_reason("Prepared regex forward length is not addressable")
      })?;
    let reverse_len =
      usize::try_from(read_u32(bytes, &mut pos)?).map_err(|_| {
        Error::from_reason("Prepared regex reverse length is not addressable")
      })?;
    let kind = match kind {
      PREPARED_KIND_META => {
        if forward_len != 0 || reverse_len != 0 {
          return Err(Error::from_reason(
            "Invalid prepared regex meta artifact",
          ));
        }
        PreparedMultiKind::Meta
      }
      PREPARED_KIND_DENSE => {
        if forward_len > PREPARED_DENSE_DFA_MAX_BYTES
          || reverse_len > PREPARED_DENSE_DFA_MAX_BYTES
        {
          return Err(Error::from_reason(
            "Prepared regex artifact is too large",
          ));
        }
        let forward = read_exact(bytes, &mut pos, forward_len)?.to_vec();
        let reverse = read_exact(bytes, &mut pos, reverse_len)?.to_vec();
        PreparedMultiKind::Dense { forward, reverse }
      }
      _ => {
        return Err(Error::from_reason("Unknown prepared regex artifact kind"));
      }
    };
    artifacts.push(PreparedMultiArtifact { fingerprint, kind });
  }
  if pos != bytes.len() {
    return Err(Error::from_reason("Trailing prepared regex artifact bytes"));
  }
  Ok(artifacts)
}

fn read_exact<'a>(
  bytes: &'a [u8],
  pos: &mut usize,
  len: usize,
) -> Result<&'a [u8]> {
  let end = pos
    .checked_add(len)
    .ok_or_else(|| Error::from_reason("Prepared regex artifact overflow"))?;
  let value = bytes.get(*pos..end).ok_or_else(truncated_artifact_error)?;
  *pos = end;
  Ok(value)
}

fn truncated_artifact_error() -> Error {
  Error::from_reason("Truncated prepared regex artifact")
}

fn read_array<const N: usize>(
  bytes: &[u8],
  pos: &mut usize,
) -> Result<[u8; N]> {
  read_exact(bytes, pos, N)?
    .try_into()
    .map_err(|_| truncated_artifact_error())
}

fn read_u8(bytes: &[u8], pos: &mut usize) -> Result<u8> {
  read_array(bytes, pos).map(u8::from_le_bytes)
}

fn read_u32(bytes: &[u8], pos: &mut usize) -> Result<u32> {
  read_array(bytes, pos).map(u32::from_le_bytes)
}

fn read_u64(bytes: &[u8], pos: &mut usize) -> Result<u64> {
  read_array(bytes, pos).map(u64::from_le_bytes)
}

fn write_u32(out: &mut Vec<u8>, value: u32) {
  out.extend_from_slice(&value.to_le_bytes());
}

fn write_u64(out: &mut Vec<u8>, value: u64) {
  out.extend_from_slice(&value.to_le_bytes());
}

fn prepared_fingerprint(patterns: &[String]) -> Result<u64> {
  let mut hash = PREPARED_FINGERPRINT_OFFSET;
  hash = fingerprint_byte(hash, PREPARED_SCHEMA_VERSION);
  hash = fingerprint_usize(hash, patterns.len())?;
  for pattern in patterns {
    hash = fingerprint_usize(hash, pattern.len())?;
    hash = fingerprint_bytes(hash, pattern.as_bytes());
  }
  Ok(hash)
}

fn fingerprint_usize(hash: u64, value: usize) -> Result<u64> {
  let value = u64::try_from(value)
    .map_err(|_| Error::from_reason("Prepared regex fingerprint overflow"))?;
  Ok(fingerprint_bytes(hash, &value.to_le_bytes()))
}

fn fingerprint_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
  for byte in bytes {
    hash = fingerprint_byte(hash, *byte);
  }
  hash
}

fn fingerprint_byte(hash: u64, byte: u8) -> u64 {
  (hash ^ u64::from(byte)).wrapping_mul(PREPARED_FINGERPRINT_PRIME)
}

/// Patterns sorted by the engine path that searches them.
#[derive(Default)]
struct CompiledPatterns {
  fast_cores: Vec<String>,
  fast_info: Vec<PatternInfo>,
  slow_cores: Vec<String>,
  slow_info: Vec<PatternInfo>,
  fallbacks: Vec<FallbackPattern>,
}

impl CompiledPatterns {
  fn add(
    &mut self,
    index: u32,
    pattern: &str,
    options: Options,
    prepared: &PreparedMode,
  ) -> Result<()> {
    let (stripped, mut eb) = strip_edge_boundaries(pattern);

    if options.whole_words && options.unicode_boundaries {
      let word_edge = EdgeCheck {
        boundary: true,
        non_boundary: false,
      };
      eb = EdgeBoundaries {
        leading: word_edge,
        trailing: word_edge,
      };
    }

    let (core, verifier) = build_verifier(&stripped)
      .map_err(|reason| pattern_error(index, &reason))?;

    // Detect internal \b/\B that would cause DFA
    // state explosion in the multi-pattern DFA.
    // Replace with (?-u:\b) for the DFA core, and
    // verify matches against the individual pattern
    // (which keeps Unicode \b semantics).
    //
    // Skip the optimization if the pattern contains
    // non-ASCII characters: ASCII \b doesn't recognise
    // non-ASCII word characters, so it would miss
    // matches at Unicode word boundaries (false
    // negatives that verification can't recover).
    let internal_b = has_internal_boundary(&core) && !has_non_ascii(&core);

    // Any verifier, \B, or internal \b → slow
    // path. Only Verifier::None with no special
    // boundaries goes to fast path, because find_iter
    // can't retry rejected positions for other patterns.
    let needs_slow = !matches!(&verifier, Verifier::None)
      || eb.leading.non_boundary
      || eb.trailing.non_boundary
      || internal_b;

    let individual =
      if can_skip_individual_fast_probe(prepared, needs_slow, &core) {
        None
      } else if let Ok(individual) = MetaRegex::new(&core) {
        Some(individual)
      } else {
        // Core doesn't compile in MetaRegex.
        return self.add_fallbacks(index, &stripped, eb);
      };

    if !needs_slow {
      self.fast_cores.push(core);
      self.fast_info.push(PatternInfo {
        original_index: index,
        verifier,
        boundaries: eb,
        // Fast path patterns never query individual or fallback state.
        individual: None,
        has_internal_b: false,
        fancy_fallback: None,
      });
      return Ok(());
    }

    // Build fancy-regex fallback for patterns
    // with verifiers. When the DFA finds a greedy
    // match that the verifier rejects, fancy-regex
    // can backtrack quantifiers to find a shorter
    // valid match. This fixes cases where `\s*`
    // overshoots past a valid match and the
    // trailing lookahead fails.
    //
    // For Complex verifiers, the inner regex is
    // already compiled from the same source string,
    // so we clone it instead of recompiling.
    let fancy_fallback = match &verifier {
      Verifier::Complex(re) => Some(re.clone()),
      Verifier::Inline(_) => {
        // First convert raw \b/\B to (?-u:\b) form,
        // then expand to lookaround for fancy_regex.
        // Without this, ascii_boundary_for_fancy is a
        // no-op since stripped contains raw \b, not
        // the (?-u:\b) form it searches for.
        let fallback_source = restore_edge_boundaries(&stripped, eb);
        let with_ascii_b = ascii_internal_boundaries(&fallback_source);
        let fancy_pat = ascii_boundary_for_fancy(&with_ascii_b);
        build_fancy_regex(&fancy_pat).ok()
      }
      Verifier::None => None,
    };

    self.slow_cores.push(if internal_b {
      ascii_internal_boundaries(&core)
    } else {
      core
    });
    self.slow_info.push(PatternInfo {
      original_index: index,
      verifier,
      boundaries: eb,
      individual,
      has_internal_b: internal_b,
      fancy_fallback,
    });
    Ok(())
  }

  fn add_fallbacks(
    &mut self,
    index: u32,
    stripped: &str,
    boundaries: EdgeBoundaries,
  ) -> Result<()> {
    let patterns = split_large_alternation(stripped, FALLBACK_ALT_CHUNK_SIZE)
      .unwrap_or_else(|| vec![stripped.to_string()]);
    for pattern in patterns {
      let regex = build_fancy_regex(&ascii_boundary_for_fancy(&pattern))
        .map_err(|reason| pattern_error(index, &reason))?;
      let candidate =
        MetaRegex::new(&strip_fallback_candidate_str(&pattern)).ok();
      self.fallbacks.push(FallbackPattern {
        original_index: index,
        regex,
        boundaries,
        candidate,
        context: pattern
          .len()
          .saturating_mul(2)
          .clamp(FALLBACK_MIN_CONTEXT, FALLBACK_MAX_CONTEXT),
      });
    }
    Ok(())
  }
}

fn pattern_error(index: u32, reason: &str) -> Error {
  Error::from_reason(format!("Failed to compile pattern {index}: {reason}"))
}

/// Look up the pattern an automaton match belongs to.
///
/// The automaton and the pattern list are built from the same sources, and a
/// loaded automaton must declare the same pattern count.
fn matched_pattern(
  patterns: &[PatternInfo],
  m: AutomataMatch,
) -> Result<&PatternInfo> {
  patterns
    .get(m.pattern().as_usize())
    .ok_or_else(|| Error::from_reason("Regex match names an unknown pattern"))
}

/// Collect the matches of one fancy-regex fallback pattern.
fn collect_fallback(
  fb: &FallbackPattern,
  haystack: &str,
  mode: &BoundaryMode,
  all: &mut Vec<RawMatch>,
) {
  let mut pos = 0;
  while pos <= haystack.len() {
    let next = pos.saturating_add(1);
    if let Some(ref candidate) = fb.candidate {
      let input = Input::new(haystack).range(pos..);
      let Some(m) = candidate.find(input) else {
        break;
      };
      if let Some(found) =
        verify_fallback_at(fb, haystack, m.start(), m.end(), mode)
      {
        all.push(found);
        pos = next.max(found.2);
      } else {
        pos = next_char_pos(haystack, m.start());
      }
      continue;
    }

    match safe_fancy_find_result(&fb.regex, haystack, pos) {
      Ok(Some((start, end))) => {
        if fb.boundaries.check_with_mode(haystack, start, end, mode) {
          all.push((fb.original_index, start, end));
          pos = next.max(end);
        } else {
          pos = start.saturating_add(1);
        }
      }
      Ok(None) => break,
      Err(()) => pos = next_char_pos(haystack, pos),
    }
  }
}

const fn packed_capacity(matches: &[RawMatch]) -> usize {
  matches.len().saturating_mul(PACKED_MATCH_FIELDS)
}

fn pack_byte_offsets(selected: Vec<RawMatch>) -> Result<Vec<u32>> {
  let mut packed = Vec::with_capacity(packed_capacity(&selected));
  for (pat, start, end) in selected {
    packed.push(pat);
    packed.push(usize_to_u32("Match start offset", start)?);
    packed.push(usize_to_u32("Match end offset", end)?);
  }
  Ok(packed)
}

// Keep presence queries separate from leftmost span selection. An all-match
// automaton identifies overlapping candidates in one scan, but cannot supply
// the spans needed to check stripped word boundaries.
#[derive(Default)]
struct FastPresence {
  all: OnceLock<Option<MetaRegex>>,
  checks: OnceLock<Vec<OnceLock<Option<MetaRegex>>>>,
  ascii: OnceLock<Option<MetaRegex>>,
}

pub struct RegexSet {
  /// Fast DFA: patterns with `Verifier::None`
  /// and no \B boundaries.
  fast_multi: Option<MultiRegex>,
  fast_info: Vec<PatternInfo>,
  // Leftmost search and all-pattern presence require different automata.
  // Keep the latter off the construction and prepared-load paths.
  fast_sources: Vec<String>,
  fast_presence: FastPresence,
  fast_edges: OnceLock<Option<MetaRegex>>,
  alternate_ends:
    OnceLock<Vec<OnceLock<Option<regex_syntax::hir::literal::Seq>>>>,
  /// Slow DFA: patterns with verifiers or \B.
  /// Uses manual loop with shadowed check.
  slow_multi: Option<MultiRegex>,
  slow_info: Vec<PatternInfo>,
  /// Fancy-regex fallback patterns.
  fallbacks: Vec<FallbackPattern>,
  pattern_count: u32,
  pattern_count_usize: usize,
  slow_boundaries_can_differ: bool,
  unicode_wb: bool,
}

impl RegexSet {
  pub fn new(patterns: Vec<String>, options: Options) -> Result<Self> {
    let mut prepared = PreparedMode::None;
    Self::build(patterns, options, &mut prepared)
  }

  pub fn prepare(patterns: Vec<String>, options: Options) -> Result<Vec<u8>> {
    let mut prepared = PreparedMode::Capture {
      artifacts: Vec::new(),
    };
    _ = Self::build(patterns, options, &mut prepared)?;
    prepared.finish()
  }

  pub fn with_prepared(
    patterns: Vec<String>,
    options: Options,
    bytes: &[u8],
  ) -> Result<Self> {
    // Avoid per-pattern probes unless artifact alignment proves the route drifted.
    match Self::with_prepared_probe(
      patterns.clone(),
      options,
      bytes,
      FastProbeMode::OptimisticLoad,
    ) {
      Ok(set) => Ok(set),
      Err(error) if error.is_prepared_artifact_alignment_error() => {
        Self::with_prepared_probe(
          patterns,
          options,
          bytes,
          FastProbeMode::Verified,
        )
      }
      Err(error) => Err(error),
    }
  }

  fn with_prepared_probe(
    patterns: Vec<String>,
    options: Options,
    bytes: &[u8],
    fast_probe: FastProbeMode,
  ) -> Result<Self> {
    let mut prepared = PreparedMode::decode_with_fast_probe(bytes, fast_probe)?;
    let set = Self::build(patterns, options, &mut prepared)?;
    _ = prepared.finish()?;
    Ok(set)
  }

  fn build(
    patterns: Vec<String>,
    options: Options,
    prepared: &mut PreparedMode,
  ) -> Result<Self> {
    let unicode_wb = options.unicode_boundaries;
    let pattern_count_usize = patterns.len();
    let pattern_count = usize_to_u32("Pattern count", pattern_count_usize)?;

    let wrapped: Vec<String> = if options.whole_words && !unicode_wb {
      patterns
        .iter()
        .map(|p| format!("(?-u:\\b)(?:{p})(?-u:\\b)"))
        .collect()
    } else {
      patterns
    };

    let mut compiled = CompiledPatterns::default();
    for (index, pattern) in wrapped.iter().enumerate() {
      compiled.add(
        usize_to_u32("Pattern index", index)?,
        pattern,
        options,
        prepared,
      )?;
    }
    let CompiledPatterns {
      fast_cores,
      fast_info,
      slow_cores,
      slow_info,
      fallbacks,
    } = compiled;

    let fast_multi = build_prepared_multi(&fast_cores, prepared)?;
    let slow_multi = build_prepared_multi(&slow_cores, prepared)?;

    // A shared start only implies the same boundary verdict for identical
    // leading checks. Even identical trailing checks can see different ends.
    let slow_boundaries_can_differ = slow_info.first().is_some_and(|first| {
      slow_info.len() > 1
        && slow_info.iter().any(|pi| {
          pi.boundaries.trailing.has_any()
            || pi.boundaries.leading != first.boundaries.leading
        })
    });

    Ok(Self {
      fast_multi,
      fast_info,
      fast_sources: fast_cores,
      fast_presence: FastPresence::default(),
      fast_edges: OnceLock::new(),
      alternate_ends: OnceLock::new(),
      slow_multi,
      slow_info,
      fallbacks,
      pattern_count,
      pattern_count_usize,
      slow_boundaries_can_differ,
      unicode_wb,
    })
  }

  #[must_use]
  pub const fn pattern_count(&self) -> u32 {
    self.pattern_count
  }

  /// Pattern counts for the fast DFA, verified DFA, and fancy fallback paths.
  #[must_use]
  pub fn engine_path_counts(&self) -> [u32; 3] {
    [
      u32::try_from(self.fast_info.len()).unwrap_or(u32::MAX),
      u32::try_from(self.slow_info.len()).unwrap_or(u32::MAX),
      u32::try_from(self.fallbacks.len()).unwrap_or(u32::MAX),
    ]
  }

  // ── Core match collection (single source) ──

  /// Boundary policy shared by span selection and pattern presence.
  fn boundary_mode(&self, haystack: &str) -> BoundaryMode {
    let any_boundaries = self
      .fast_info
      .iter()
      .chain(self.slow_info.iter())
      .any(|pi| pi.boundaries.has_any())
      || self.fallbacks.iter().any(|fb| fb.boundaries.has_any());

    if !any_boundaries {
      return BoundaryMode::Inline { unicode: false };
    }

    // Check if unicodeBoundaries was set. We can
    // infer this from whether edge boundaries were
    // stripped (only happens with unicodeBoundaries).
    let unicode = self.unicode_wb;

    if unicode && needs_segmenter(haystack) {
      BoundaryMode::Segmenter {
        bitset: compute_uax29_boundaries(haystack),
      }
    } else {
      BoundaryMode::Inline { unicode }
    }
  }

  /// Collect all verified matches, in order and without overlaps.
  fn collect_matches(&self, haystack: &str) -> Result<Vec<RawMatch>> {
    let mode = self.boundary_mode(haystack);
    let mut all: Vec<RawMatch> = Vec::new();
    self.collect_fast(haystack, &mode, &mut all)?;
    let has_shadowed = self.collect_slow(haystack, &mode, &mut all)?;
    for fb in &self.fallbacks {
      collect_fallback(fb, haystack, &mode, &mut all);
    }

    // Each automaton and each fallback pattern reports its own matches in
    // position order. Sort only when several of them, or shadowed
    // alternatives, contributed.
    let single_source = matches!(
      (
        &self.fast_multi,
        &self.slow_multi,
        self.fallbacks.as_slice()
      ),
      (_, None, []) | (None, _, []) | (None, None, [_])
    );
    if (!single_source || has_shadowed) && all.len() > 1 {
      return Ok(Self::select_non_overlapping(all));
    }
    Ok(all)
  }

  /// Fast DFA: single pass.
  fn collect_fast(
    &self,
    haystack: &str,
    mode: &BoundaryMode,
    all: &mut Vec<RawMatch>,
  ) -> Result<()> {
    let Some(multi) = &self.fast_multi else {
      return Ok(());
    };
    // A rejected span can hide another valid start or end.
    let mut rejected = false;
    let mut ascii = None;
    // Feed the selected end back into the iterator. Advancing by the raw
    // span can let a now-overlapping candidate hide the next valid word.
    let mut searcher = Searcher::new(Input::new(haystack));
    let mut accepted = Ok(None);
    while let Some(m) = searcher.advance(|input| {
      let Some(raw) = multi.find(input.clone()) else {
        return Ok(None);
      };
      let pi = match matched_pattern(&self.fast_info, raw) {
        Ok(pi) => pi,
        Err(error) => {
          accepted = Err(error);
          return Ok(Some(raw));
        }
      };
      if check_match(haystack, raw.start(), raw.end(), pi, mode).is_ok() {
        accepted = Ok(Some(pi.original_index));
        return Ok(Some(raw));
      }
      accepted = Ok(None);
      if *ascii.get_or_insert_with(|| haystack.is_ascii()) {
        rejected = true;
      } else if let Some(end) = self.alternate_end(
        raw.pattern().as_usize(),
        haystack,
        raw.start(),
        mode,
      ) {
        accepted = Ok(Some(pi.original_index));
        return Ok(Some(AutomataMatch::new(raw.pattern(), raw.start()..end)));
      }
      Ok(Some(raw))
    }) {
      if let Some(original_index) = std::mem::replace(&mut accepted, Ok(None))?
      {
        all.push((original_index, m.start(), m.end()));
      }
    }
    if rejected
      && let Some(regex) =
        self.ascii_edge_regex(&self.fast_edges, MatchKind::LeftmostFirst)
    {
      all.clear();
      for m in regex.find_iter(haystack) {
        let pi = matched_pattern(&self.fast_info, m)?;
        all.push((pi.original_index, m.start(), m.end()));
      }
    }
    Ok(())
  }

  /// Slow DFA: manual loop with shadowed check. Returns whether a shadowed
  /// pattern contributed a match.
  fn collect_slow(
    &self,
    haystack: &str,
    mode: &BoundaryMode,
    all: &mut Vec<RawMatch>,
  ) -> Result<bool> {
    let Some(multi) = &self.slow_multi else {
      return Ok(false);
    };
    let mut has_shadowed = false;
    let mut pos = 0;
    while pos <= haystack.len() {
      let Some(m) = multi.find(Input::new(haystack).range(pos..)) else {
        break;
      };
      let pi = matched_pattern(&self.slow_info, m)?;
      let next = pos.saturating_add(1);
      let Err(rejection) = check_match(haystack, m.start(), m.end(), pi, mode)
      else {
        all.push((pi.original_index, m.start(), m.end()));
        pos = m.end().max(next);
        continue;
      };
      let backtracked =
        try_verifier_fallback(pi, haystack, m.start(), m.end(), mode)
          .map(|(start, end)| (pi.original_index, start, end));
      // Other patterns may have a valid match at the same start position.
      let shadowed = if self.needs_shadowed_check(&rejection) {
        self.find_shadowed_slow(
          haystack,
          m.start(),
          m.pattern().as_usize(),
          mode,
        )
      } else {
        None
      };
      has_shadowed |= shadowed.is_some();
      pos = backtracked
        .iter()
        .chain(&shadowed)
        .map(|(_, _, end)| next.max(*end))
        .max()
        .unwrap_or_else(|| m.start().saturating_add(1));
      all.extend(backtracked);
      all.extend(shadowed);
    }
    Ok(has_shadowed)
  }

  /// Sort matches and select non-overlapping.
  fn select_non_overlapping(mut all: Vec<RawMatch>) -> Vec<RawMatch> {
    // Leftmost first, then longest.
    all.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| b.2.cmp(&a.2)));
    let mut last_end: usize = 0;
    all.retain(|&(_, start, end)| {
      let selected = start >= last_end;
      if selected {
        last_end = end;
      }
      selected
    });
    all
  }

  fn find_shadowed_slow(
    &self,
    haystack: &str,
    at: usize,
    skip: usize,
    mode: &BoundaryMode,
  ) -> Option<RawMatch> {
    for (idx, pi) in self.slow_info.iter().enumerate() {
      if idx == skip {
        continue;
      }
      let Some(individual) = &pi.individual else {
        continue;
      };
      let input = Input::new(haystack).range(at..).anchored(Anchored::Yes);
      let Some(m) = individual.find(input).filter(|m| m.start() == at) else {
        continue;
      };
      if check_match(haystack, m.start(), m.end(), pi, mode).is_ok() {
        return Some((pi.original_index, m.start(), m.end()));
      }
      if let Some((start, end)) =
        try_verifier_fallback(pi, haystack, m.start(), m.end(), mode)
      {
        return Some((pi.original_index, start, end));
      }
    }
    None
  }

  const fn needs_shadowed_check(&self, rejection: &Rejection) -> bool {
    match rejection {
      Rejection::Verifier => true,
      Rejection::Boundary => self.slow_boundaries_can_differ,
    }
  }

  // ── Internal methods ──────────────────────

  fn is_match_inner(&self, haystack: &str) -> bool {
    let mode = self.boundary_mode(haystack);

    // A selected span rejected at its boundaries can hide a valid
    // independent match. Retry only after all selected spans failed.
    if let Some(ref multi) = self.fast_multi {
      let mut rejected = false;
      let found = multi.any_match(haystack, |m| {
        let valid = matched_pattern(&self.fast_info, m).is_ok_and(|pi| {
          check_match(haystack, m.start(), m.end(), pi, &mode).is_ok()
        });
        rejected |= !valid;
        valid
      });
      if found
        || (rejected
          && self.fast_matching_indices(haystack, &mode).next().is_some())
      {
        return true;
      }
    }

    if let Some(ref multi) = self.slow_multi
      && self.slow_presence(multi, haystack, &mode)
    {
      return true;
    }

    // An ASCII internal boundary in the aggregate can miss candidates
    // adjacent to non-ASCII word characters.
    if !self.slow_info.is_empty()
      && !haystack.is_ascii()
      && self.slow_info.iter().any(|pi| {
        pi.has_internal_b
          && pi.individual.as_ref().is_some_and(|regex| {
            verified_presence(
              |start, end| {
                try_verifier_fallback(pi, haystack, start, end, &mode).is_some()
              },
              regex,
              pi,
              haystack,
              &mode,
            )
          })
      })
    {
      return true;
    }
    self
      .fallbacks
      .iter()
      .any(|fb| fallback_matches(fb, haystack, &mode))
  }

  fn slow_presence(
    &self,
    multi: &MultiRegex,
    haystack: &str,
    mode: &BoundaryMode,
  ) -> bool {
    let mut pos = 0;
    while pos <= haystack.len() {
      let Some(m) = multi.find(Input::new(haystack).range(pos..)) else {
        break;
      };
      if let Ok(pi) = matched_pattern(&self.slow_info, m) {
        let Err(rejection) =
          check_match(haystack, m.start(), m.end(), pi, mode)
        else {
          return true;
        };
        if try_verifier_fallback(pi, haystack, m.start(), m.end(), mode)
          .is_some()
          || (self.needs_shadowed_check(&rejection)
            && self
              .find_shadowed_slow(
                haystack,
                m.start(),
                m.pattern().as_usize(),
                mode,
              )
              .is_some())
        {
          return true;
        }
      }
      pos = m.start().saturating_add(1);
    }
    false
  }

  fn find_iter_packed_inner(&self, haystack: &str) -> Result<Vec<u32>> {
    let selected = self.collect_matches(haystack)?;
    let Some((_, _, last_end)) = selected.last() else {
      return Ok(Vec::new());
    };
    let bytes = haystack.as_bytes();
    // UTF-8 byte and UTF-16 code-unit offsets coincide up to the first
    // non-ASCII character. Text after the last match has no effect.
    if bytes.get(..*last_end).is_some_and(<[u8]>::is_ascii) {
      return pack_byte_offsets(selected);
    }

    let mut packed = Vec::with_capacity(packed_capacity(&selected));
    let mut last_byte: usize = 0;
    let mut last_utf16: u32 = 0;

    for (pat, start, end) in selected {
      let utf16_start = last_utf16
        .checked_add(byte_span_utf16_len(bytes, last_byte, start)?)
        .ok_or_else(|| {
          Error::from_reason("UTF-16 start offset exceeds u32 range")
        })?;
      let utf16_end = utf16_start
        .checked_add(byte_span_utf16_len(bytes, start, end)?)
        .ok_or_else(|| {
          Error::from_reason("UTF-16 end offset exceeds u32 range")
        })?;
      last_byte = end;
      last_utf16 = utf16_end;

      packed.push(pat);
      packed.push(utf16_start);
      packed.push(utf16_end);
    }
    Ok(packed)
  }

  /// Byte-offset counterpart of [`Self::find_iter_packed_inner`].
  ///
  /// Emits raw UTF-8 byte offsets instead of UTF-16 code-unit
  /// offsets, so no UTF-16 translation is needed.
  fn find_iter_packed_bytes_inner(&self, haystack: &str) -> Result<Vec<u32>> {
    pack_byte_offsets(self.collect_matches(haystack)?)
  }

  #[must_use]
  pub fn is_match(&self, haystack: &str) -> bool {
    self.is_match_inner(haystack)
  }

  pub fn is_match_buf(&self, haystack: &[u8]) -> Result<bool> {
    let text = std::str::from_utf8(haystack)
      .map_err(|e| Error::from_reason(format!("Invalid UTF-8: {e}")))?;
    Ok(self.is_match_inner(text))
  }

  pub fn find_iter_packed(&self, haystack: &str) -> Result<Vec<u32>> {
    self.find_iter_packed_inner(haystack)
  }

  pub fn find_iter_packed_buf(&self, haystack: &[u8]) -> Result<Vec<u32>> {
    let text = std::str::from_utf8(haystack)
      .map_err(|e| Error::from_reason(format!("Invalid UTF-8: {e}")))?;
    self.find_iter_packed_inner(text)
  }

  /// Byte-offset counterpart of [`RegexSet::find_iter_packed`].
  ///
  /// Same packed layout `[pattern, start, end, ...]`, but offsets
  /// are raw UTF-8 byte offsets rather than UTF-16 code units.
  /// Intended for native Rust consumers that slice `&str` directly.
  pub fn find_iter_packed_bytes(&self, haystack: &str) -> Result<Vec<u32>> {
    self.find_iter_packed_bytes_inner(haystack)
  }

  /// Byte-offset counterpart of [`RegexSet::find_iter_packed_buf`].
  pub fn find_iter_packed_bytes_buf(
    &self,
    haystack: &[u8],
  ) -> Result<Vec<u32>> {
    let text = std::str::from_utf8(haystack)
      .map_err(|e| Error::from_reason(format!("Invalid UTF-8: {e}")))?;
    self.find_iter_packed_bytes_inner(text)
  }

  // On mixed-script text, retry only the rejected start. Running the
  // Unicode-boundary automaton over the entire input disables the fast DFA.
  fn alternate_end(
    &self,
    index: usize,
    haystack: &str,
    start: usize,
    mode: &BoundaryMode,
  ) -> Option<usize> {
    let boundaries = self.fast_info.get(index)?.boundaries;
    if !boundaries.trailing.boundary
      || !boundaries.leading.accepts(haystack, start, mode)
    {
      return None;
    }
    let checks = self
      .alternate_ends
      .get_or_init(|| vec![OnceLock::new(); self.fast_sources.len()]);
    let source = self.fast_sources.get(index)?;
    let alternatives = checks
      .get(index)?
      .get_or_init(|| exact_alternatives(source))
      .as_ref()?;
    let suffix = haystack.as_bytes().get(start..)?;
    alternatives.literals()?.iter().find_map(|literal| {
      let bytes = literal.as_bytes();
      let end = start.checked_add(bytes.len())?;
      (suffix.starts_with(bytes)
        && boundaries.check_with_mode(haystack, start, end, mode))
      .then_some(end)
    })
  }

  // On ASCII input the native and external boundary policies coincide.
  // Restoring the assertions lets the engine backtrack to another end at
  // the same start, without manually probing every substring.
  fn ascii_edge_regex<'a>(
    &self,
    cache: &'a OnceLock<Option<MetaRegex>>,
    kind: MatchKind,
  ) -> Option<&'a MetaRegex> {
    cache
      .get_or_init(|| {
        let patterns = self
          .fast_sources
          .iter()
          .zip(&self.fast_info)
          .map(|(source, pi)| {
            restore_edge_boundaries(&format!("(?:{source})"), pi.boundaries)
          })
          .collect::<Vec<_>>();
        MetaRegex::builder()
          .configure(MetaRegex::config().match_kind(kind))
          .build_many(&patterns)
          .ok()
      })
      .as_ref()
  }

  fn fast_matching_indices<'a>(
    &'a self,
    haystack: &'a str,
    mode: &'a BoundaryMode,
  ) -> impl Iterator<Item = u32> + 'a {
    let presence = &self.fast_presence;
    let edges = if self.fast_info.iter().any(|pi| pi.boundaries.has_any())
      && haystack.is_ascii()
    {
      self.ascii_edge_regex(&presence.ascii, MatchKind::All)
    } else {
      None
    };
    let aggregate = edges.or_else(|| {
      presence
        .all
        .get_or_init(|| {
          MetaRegex::builder()
            .configure(MetaRegex::config().match_kind(MatchKind::All))
            .build_many(&self.fast_sources)
            .ok()
        })
        .as_ref()
    });
    let mut candidates = PatternSet::new(self.fast_info.len());
    if let Some(regex) = aggregate {
      regex.which_overlapping_matches(&Input::new(haystack), &mut candidates);
    }
    self
      .fast_info
      .iter()
      .enumerate()
      .filter_map(move |(index, pi)| {
        if aggregate.is_some() {
          if !candidates.contains(regex_automata::PatternID::must(index)) {
            return None;
          }
          if edges.is_some() || !pi.boundaries.has_any() {
            return Some(pi.original_index);
          }
        }
        let checks = presence
          .checks
          .get_or_init(|| vec![OnceLock::new(); self.fast_sources.len()]);
        let source = self.fast_sources.get(index)?;
        let regex = checks
          .get(index)?
          .get_or_init(|| MetaRegex::new(source).ok())
          .as_ref()?;
        verified_presence(
          |start, _| self.alternate_end(index, haystack, start, mode).is_some(),
          regex,
          pi,
          haystack,
          mode,
        )
        .then_some(pi.original_index)
      })
  }

  /// Return every matching pattern index once, in declaration order.
  #[must_use]
  pub fn which_match(&self, haystack: &str) -> Vec<u32> {
    if self.pattern_count == 1 {
      return if self.is_match(haystack) {
        vec![0]
      } else {
        Vec::new()
      };
    }
    let mode = self.boundary_mode(haystack);
    let mut result = Vec::new();
    if self.fast_multi.is_some() {
      result.extend(self.fast_matching_indices(haystack, &mode));
    }
    for pi in &self.slow_info {
      if pi.individual.as_ref().is_some_and(|regex| {
        verified_presence(
          |start, end| {
            try_verifier_fallback(pi, haystack, start, end, &mode).is_some()
          },
          regex,
          pi,
          haystack,
          &mode,
        )
      }) {
        result.push(pi.original_index);
      }
    }
    for fb in &self.fallbacks {
      if fallback_matches(fb, haystack, &mode) {
        result.push(fb.original_index);
      }
    }
    result.sort_unstable();
    result.dedup();
    result
  }

  pub fn replace_all(
    &self,
    haystack: &str,
    replacements: &[String],
  ) -> Result<String> {
    if replacements.len() != self.pattern_count_usize {
      return Err(Error::from_reason(format!(
        "Expected {} replacements, got {}",
        self.pattern_count,
        replacements.len()
      )));
    }

    let selected = self.collect_matches(haystack)?;

    let mut result = String::with_capacity(haystack.len());
    let mut last: usize = 0;

    for (pat, start, end) in selected {
      result.push_str(haystack.get(last..start).ok_or_else(span_error)?);
      let replacement = replacements
        .get(pattern_index_to_usize(pat)?)
        .ok_or_else(|| {
          Error::from_reason(format!("Invalid pattern index: {pat}"))
        })?;
      result.push_str(replacement);
      last = end;
    }
    result.push_str(haystack.get(last..).ok_or_else(span_error)?);
    Ok(result)
  }
}

// ─── Benchmark: UAX#29 word boundaries ──────

/// Compute UAX#29 word boundary positions using
/// the unicode-segmentation crate. Returns the
/// set as a sorted Vec of byte offsets.
pub fn uax29_boundaries(haystack: &[u8]) -> Result<Vec<u32>> {
  let text = std::str::from_utf8(haystack)
    .map_err(|e| Error::from_reason(format!("Invalid UTF-8: {e}")))?;

  let mut boundaries = Vec::new();
  for word in text.unicode_word_indices() {
    boundaries.push(usize_to_u32("UAX29 boundary", word.0)?);
    let end = word
      .0
      .checked_add(word.1.len())
      .ok_or_else(|| Error::from_reason("UAX29 boundary overflow"))?;
    boundaries.push(usize_to_u32("UAX29 boundary", end)?);
  }
  // Add 0 and len as boundaries
  if boundaries.first().is_none_or(|first| *first != 0) {
    boundaries.insert(0, 0);
  }
  let len = usize_to_u32("UAX29 text length", text.len())?;
  if *boundaries.last().unwrap_or(&0) != len {
    boundaries.push(len);
  }
  boundaries.sort_unstable();
  boundaries.dedup();
  Ok(boundaries)
}

#[cfg(test)]
mod tests {
  use super::*;
  use proptest::strategy::Strategy as _;
  use proptest::test_runner::{
    Config as ProptestConfig, TestCaseError, TestRunner,
  };

  #[test]
  fn options_builder_preserves_defaults_and_overrides() {
    assert_eq!(Options::builder().build(), Options::default());
    assert_eq!(
      Options::builder()
        .whole_words(true)
        .unicode_boundaries(false)
        .build(),
      Options {
        whole_words: true,
        unicode_boundaries: false,
      }
    );
  }

  fn test_case_error(error: &Error) -> TestCaseError {
    TestCaseError::fail(error.to_string())
  }

  #[test]
  fn split_large_alternation_skips_negative_lookaround_groups() {
    let alts = (0..140)
      .map(|i| format!("BAD{i}"))
      .collect::<Vec<_>>()
      .join("|");
    let pattern = format!(r"foo(?!(?:{alts}))\w+");

    assert!(split_large_alternation(&pattern, 128).is_none());
  }

  #[test]
  fn split_large_alternation_keeps_negative_assertion_intact() {
    let alts = (0..140)
      .map(|i| format!("GOOD{i}"))
      .collect::<Vec<_>>()
      .join("|");
    let pattern = format!(r"(?:{alts})(?!BAD)");

    let chunks = split_large_alternation(&pattern, 128);
    assert!(chunks.is_some(), "outer alternation should split");
    let Some(chunks) = chunks else {
      return;
    };
    assert_eq!(chunks.len(), 2);
    assert!(chunks.iter().all(|chunk| chunk.ends_with("(?!BAD)")));
  }

  #[test]
  fn split_group_ignores_class_parens() {
    let pattern = r"foo(?=\s|[.,;!?)]|$)bar";
    let lookahead = pattern.trim_start_matches("foo");
    let group = split_group(lookahead);

    assert_eq!(group, Some((r"(?=\s|[.,;!?)]|$)", "bar")));
  }

  #[test]
  fn fallback_candidate_strips_full_lookahead() {
    let pattern = r"foo(?=\s|[.,;!?)]|$)bar";

    assert_eq!(strip_fallback_candidate_str(pattern), "foobar");
  }

  #[test]
  fn whole_word_alternatives_keep_their_end_in_multilingual_text() -> Result<()>
  {
    for sources in [vec!["a|ab"], vec!["a|ab", "z"]] {
      let options = Options::builder().whole_words(true).build();
      let set = RegexSet::new(
        sources.into_iter().map(String::from).collect(),
        options,
      )?;
      for text in ["ab", "ab č", "ab 🦊", "ab\u{301}", "ab e\u{301}", "ab 中文"]
      {
        assert!(set.is_match(text), "{text}");
        assert_eq!(set.which_match(text), vec![0], "{text}");
        assert_eq!(set.find_iter_packed_bytes(text)?, vec![0, 0, 2], "{text}");
      }
      for text in ["abč", "éab"] {
        assert!(!set.is_match(text), "{text}");
        assert!(set.which_match(text).is_empty(), "{text}");
        assert!(set.collect_matches(text)?.is_empty(), "{text}");
      }
    }
    Ok(())
  }

  #[test]
  fn whole_word_iteration_resumes_after_the_selected_alternative() -> Result<()>
  {
    let options = Options::builder().whole_words(true).build();
    let set = RegexSet::new(vec![String::from("a|ab-b|b-c|c")], options)?;
    for text in ["ab-b-c", "ab-b-c č"] {
      assert_eq!(set.find_iter_packed_bytes(text)?, vec![0, 0, 4, 0, 5, 6]);
      assert_eq!(
        set.replace_all(text, &[String::from("x")])?,
        text.replace("ab-b-c", "x-x")
      );
    }
    Ok(())
  }

  #[test]
  fn alternate_ends_require_bounded_complete_literals() {
    for source in [r"a|a.{0,4000}b", "a|a.*b", "a|ab$", "a|a{2,5000}"] {
      assert!(exact_alternatives(source).is_none(), "{source}");
    }
  }

  #[test]
  fn alternate_ends_respect_ascii_word_mode() -> Result<()> {
    let options = Options::builder()
      .whole_words(true)
      .unicode_boundaries(false)
      .build();
    let set = RegexSet::new(vec![String::from("a|ab")], options)?;
    assert!(set.is_match("abč"));
    assert_eq!(set.which_match("abč"), vec![0]);
    assert_eq!(set.find_iter_packed_bytes("abč")?, vec![0, 0, 2]);
    Ok(())
  }

  #[test]
  fn alternate_ends_preserve_external_word_checks() -> Result<()> {
    let options = Options::builder().whole_words(true).build();
    let set =
      RegexSet::new(vec![String::from("a"), String::from("z")], options)?;
    let text = "a\u{301}";
    assert_eq!(set.which_match(text), vec![0]);
    assert_eq!(set.collect_matches(text)?, vec![(0, 0, 1)]);
    Ok(())
  }

  #[test]
  fn presence_retains_surrounding_context_and_overlapping_starts() -> Result<()>
  {
    for (sources, text, whole_words, expected) in [
      (vec!["a|ab", "z"], "ab", true, vec![0]),
      (vec!["(?:a|ab)(?!x)", "z"], "ab", true, vec![0]),
      (vec!["xfoo-", "foo-foo"], "xfoo-foo-foo", true, vec![0, 1]),
      (vec!["foo-foo"], "xfoo-foo-foo", true, vec![0]),
      (vec![r"\w\b!", "z"], "é!", false, vec![0]),
      (vec![r"\w\b!"], "é!", false, vec![0]),
      (
        vec!["a(?=x)", "a(?!.*z)"],
        "axxxxxxxxxxxxxxxxxxxxxxxxxxxxxxz",
        false,
        vec![0],
      ),
      (
        vec!["a(?!.*z)"],
        "axxxxxxxxxxxxxxxxxxxxxxxxxxxxxxz",
        false,
        vec![],
      ),
    ] {
      let options = Options::builder().whole_words(whole_words).build();
      let patterns = sources.into_iter().map(String::from).collect::<Vec<_>>();
      let set = RegexSet::new(patterns, options)?;
      assert_eq!(set.which_match(text), expected, "{text}");
      assert_eq!(set.is_match(text), !expected.is_empty(), "{text}");
      if text == "ab" {
        assert_eq!(set.collect_matches(text)?, vec![(0, 0, 2)]);
      }
    }
    Ok(())
  }

  #[test]
  fn presence_reports_each_overlapping_pattern_after_preparation() -> Result<()>
  {
    for (sources, text, whole_words) in [
      (
        vec!["cat", "category", "cat", "agory", "eg"],
        "category",
        false,
      ),
      (vec![r"\d{2}\.\d{2}\.\d{4}", r"\d{4}"], "15.03.1990", false),
      (vec!["foo", "foo-bar", "bar"], "foo-bar", true),
      (vec!["cat", "category"], "category", true),
      (vec![r"(?i:[a-z]+\B)", r"\w+(?!\d)"], "test", true),
      (
        vec!["foo(?=bar)", "foo(?=b)", "foo(?=baz)", "o", "bar"],
        "foobar",
        false,
      ),
      (vec![r"(é)\1", "é", "éé"], "xéé", false),
    ] {
      let options = Options::builder().whole_words(whole_words).build();
      let patterns = sources.into_iter().map(String::from).collect::<Vec<_>>();
      let mut expected = Vec::new();
      for (index, pattern) in patterns.iter().enumerate() {
        if RegexSet::new(vec![pattern.clone()], options)?.is_match(text) {
          expected.push(usize_to_u32("pattern", index)?);
        }
      }
      let artifact = RegexSet::prepare(patterns.clone(), options)?;
      for set in [
        RegexSet::new(patterns.clone(), options)?,
        RegexSet::with_prepared(patterns, options, &artifact)?,
      ] {
        assert_eq!(set.which_match(text), expected, "{text}");
        assert_eq!(set.is_match(text), !expected.is_empty(), "{text}");
        assert_eq!(set.which_match(""), Vec::<u32>::new(), "{text}");
      }
    }
    Ok(())
  }

  #[test]
  fn prepared_regex_set_matches_unprepared_for_generated_literals() -> Result<()>
  {
    let strategy = (
      proptest::string::string_regex("[abc]{1,8}")
        .map_err(|error| Error::from_reason(error.to_string()))?,
      proptest::string::string_regex("[xyz]{1,8}")
        .map_err(|error| Error::from_reason(error.to_string()))?,
      proptest::string::string_regex("[abcxyz0-9 -]{0,120}")
        .map_err(|error| Error::from_reason(error.to_string()))?,
    );
    let mut runner = TestRunner::new(ProptestConfig::with_cases(64));
    runner
      .run(&strategy, |(first, second, haystack)| {
        let patterns = vec![
          regex::escape(&first),
          regex::escape(&second),
          String::from(r"\d{1,3}"),
        ];
        let options = Options::default();
        let replacements = vec![
          String::from("[A]"),
          String::from("[B]"),
          String::from("[N]"),
        ];
        let artifact = RegexSet::prepare(patterns.clone(), options)
          .map_err(|error| test_case_error(&error))?;
        let baseline = RegexSet::new(patterns.clone(), options)
          .map_err(|error| test_case_error(&error))?;
        let prepared = RegexSet::with_prepared(patterns, options, &artifact)
          .map_err(|error| test_case_error(&error))?;

        proptest::prop_assert_eq!(
          baseline
            .find_iter_packed(&haystack)
            .map_err(|error| test_case_error(&error))?,
          prepared
            .find_iter_packed(&haystack)
            .map_err(|error| test_case_error(&error))?
        );
        proptest::prop_assert_eq!(
          baseline
            .find_iter_packed_bytes(&haystack)
            .map_err(|error| test_case_error(&error))?,
          prepared
            .find_iter_packed_bytes(&haystack)
            .map_err(|error| test_case_error(&error))?
        );
        proptest::prop_assert_eq!(
          baseline.which_match(&haystack),
          prepared.which_match(&haystack)
        );
        proptest::prop_assert_eq!(
          baseline.is_match(&haystack),
          prepared.is_match(&haystack)
        );
        proptest::prop_assert_eq!(
          baseline
            .replace_all(&haystack, &replacements)
            .map_err(|error| test_case_error(&error))?,
          prepared
            .replace_all(&haystack, &replacements)
            .map_err(|error| test_case_error(&error))?
        );
        Ok(())
      })
      .map_err(|error| Error::from_reason(error.to_string()))
  }

  #[test]
  fn fancy_fallback_matches_high_hex_escapes_as_code_points() -> Result<()> {
    // The backreference keeps the pattern out of the regex crate, so it runs
    // on the fancy-regex fallback; `\xE9` must match `é` there, as it does on
    // the regex-crate paths.
    let fallback =
      RegexSet::new(vec![String::from(r"(a)\1\xE9")], Options::default())?;
    assert_eq!(fallback.engine_path_counts()[2], 1);
    let direct =
      RegexSet::new(vec![String::from(r"\xE9")], Options::default())?;
    assert_eq!(direct.engine_path_counts()[2], 0);

    assert_eq!(fallback.find_iter_packed("aaé")?, vec![0, 0, 3]);
    assert_eq!(direct.find_iter_packed("aé")?, vec![0, 1, 2]);
    assert_eq!(fallback.find_iter_packed("aa\u{FF}")?, Vec::<u32>::new());
    Ok(())
  }

  #[test]
  fn fancy_fallback_folds_non_ascii_ranges_across_lead_bytes() -> Result<()> {
    // `Ÿ` (U+0178) folds to `ÿ` (U+00FF), whose UTF-8 lead byte differs;
    // the fallback's prefilter must still offer its start position.
    let set = RegexSet::new(
      vec![String::from(r"(?i)(?<=x)[à-ÿ]")],
      Options::default(),
    )?;
    assert_eq!(set.engine_path_counts()[2], 1);
    assert_eq!(set.find_iter_packed("xŸ")?, vec![0, 1, 2]);
    assert_eq!(set.find_iter_packed("xÀ")?, vec![0, 1, 2]);
    assert_eq!(set.find_iter_packed("xA")?, Vec::<u32>::new());
    Ok(())
  }

  #[test]
  fn packed_byte_offsets_diverge_from_utf16() -> Result<()> {
    // `ä` is 2 UTF-8 bytes but 1 UTF-16 code unit, so byte and
    // UTF-16 offsets for the trailing `b` diverge.
    let set = RegexSet::new(vec!["b".to_owned()], Options::default())?;
    let haystack = "äb";

    // Existing UTF-16 method: `b` is at UTF-16 offsets 1..2.
    assert_eq!(
      set.find_iter_packed(haystack)?,
      vec![0, 1, 2],
      "expected UTF-16 offsets"
    );

    // New byte-offset variant: `b` is at byte offsets 2..3.
    assert_eq!(
      set.find_iter_packed_bytes(haystack)?,
      vec![0, 2, 3],
      "expected raw UTF-8 byte offsets"
    );
    Ok(())
  }

  /// Checks byte and UTF-16 offsets against a scan for the literal.
  fn assert_literal_offsets(literal: &str, haystack: &str) -> Result<()> {
    let mut bytes = Vec::new();
    let mut utf16 = Vec::new();
    for (start, found) in haystack.match_indices(literal) {
      let end = start.saturating_add(found.len());
      let (before, _) = haystack.split_at(start);
      let (through, _) = haystack.split_at(end);
      bytes.extend([
        0,
        usize_to_u32("start", start)?,
        usize_to_u32("end", end)?,
      ]);
      utf16.extend([
        0,
        usize_to_u32("start", before.encode_utf16().count())?,
        usize_to_u32("end", through.encode_utf16().count())?,
      ]);
    }
    let escaped = regex::escape(literal);
    // A backreference to an empty group forces the fallback engine.
    for pattern in [escaped.clone(), format!(r"(){escaped}\1")] {
      let set = RegexSet::new(vec![pattern], Options::default())?;
      assert_eq!(set.find_iter_packed_bytes(haystack)?, bytes, "{literal}");
      assert_eq!(set.find_iter_packed(haystack)?, utf16, "{literal}");
      assert_eq!(set.is_match(haystack), !bytes.is_empty(), "{literal}");
      assert_eq!(
        set.replace_all(haystack, &[String::from("é")])?,
        haystack.replace(literal, "é"),
        "{literal}"
      );
    }
    Ok(())
  }

  #[test]
  fn segmenter_scan_agrees_with_every_character() {
    // Offsets around the block size, before and after other wide characters.
    for prefix in ["", "–", "हिन्दी", "é", "🦊"] {
      for padding in [0, 1, 30, 31, 32, 33, 63, 64, 65, 1_000] {
        for ch in ["", "a", "é", "–", "ह", "ก", "日", "각", "🦊", "𠀀"]
        {
          let text = format!("{prefix}{}{ch}", "a".repeat(padding));
          assert_eq!(
            needs_segmenter(&text),
            text.chars().any(char_needs_segmenter),
            "{text}"
          );
        }
      }
    }
  }

  #[test]
  fn literal_offsets_agree_with_a_scan() -> Result<()> {
    const SYMBOLS: &[&str] = &["a", "b", " ", "é", "日", "🦊", "\u{301}"];
    let text = |max| {
      proptest::collection::vec(proptest::sample::select(SYMBOLS), 0..max)
        .prop_map(|parts| parts.concat())
    };
    let literals =
      text(3).prop_filter("nonempty", |candidate| !candidate.is_empty());
    TestRunner::new(ProptestConfig::with_cases(256))
      .run(&(literals, text(40)), |(literal, haystack)| {
        assert_literal_offsets(&literal, &haystack)
          .map_err(|error| test_case_error(&error))
      })
      .map_err(|error| Error::from_reason(error.to_string()))
  }

  #[test]
  fn literal_offsets_hold_at_the_edges_of_the_text() -> Result<()> {
    let long = "é🦊 ".repeat(50_000);
    for haystack in ["", "x", "xaé日🦊", "éx", "xéx", &format!("x{long}")]
    {
      assert_literal_offsets("x", haystack)?;
    }
    for haystack in [
      "",
      "日",
      "x日",
      "日日",
      "🦊é日",
      &format!("{long}日"),
      &long,
    ] {
      assert_literal_offsets("日", haystack)?;
    }
    Ok(())
  }

  #[test]
  fn prepared_regex_set_matches_unprepared() -> Result<()> {
    let patterns = vec![
      String::from(r"\bfoo\b"),
      String::from(r"\d{2}\.\d{2}\.\d{4}"),
      String::from(r"(?i-u:bar)"),
      String::from(r"X\d+(?!\d)"),
    ];
    let options = Options::default();
    let haystack = "foo 15.03.1990 BAR X123 čfoo";
    let replacements = vec![
      String::from("[WORD]"),
      String::from("[DATE]"),
      String::from("[BAR]"),
      String::from("[CODE]"),
    ];

    let artifact = RegexSet::prepare(patterns.clone(), options)?;
    let baseline = RegexSet::new(patterns.clone(), options)?;
    let prepared = RegexSet::with_prepared(patterns, options, &artifact)?;

    assert_eq!(
      baseline.find_iter_packed(haystack)?,
      prepared.find_iter_packed(haystack)?
    );
    assert_eq!(baseline.is_match(haystack), prepared.is_match(haystack));
    assert_eq!(
      baseline.which_match(haystack),
      prepared.which_match(haystack)
    );
    assert_eq!(
      baseline.replace_all(haystack, &replacements)?,
      prepared.replace_all(haystack, &replacements)?
    );
    Ok(())
  }

  #[test]
  fn prepared_regex_set_rejects_mismatched_patterns() -> Result<()> {
    let options = Options::default();
    let artifact = RegexSet::prepare(vec![String::from("foo")], options)?;
    let result =
      RegexSet::with_prepared(vec![String::from("bar")], options, &artifact);

    assert!(result.is_err(), "artifact must match prepared patterns");
    Ok(())
  }

  #[test]
  fn prepared_regex_set_rejects_mismatched_dense_pattern_count() -> Result<()> {
    let options = Options::default();
    let source = RegexSet::prepare(vec![String::from("foo")], options)?;
    let [PreparedMultiArtifact { kind, .. }] =
      decode_prepared_artifacts(&source)?
        .try_into()
        .map_err(|_| {
          Error::from_reason("expected a single prepared regex artifact")
        })?;
    assert!(
      matches!(&kind, PreparedMultiKind::Dense { .. }),
      "simple patterns should produce dense artifacts"
    );

    let patterns = vec![String::from("foo"), String::from("bar")];
    let artifact = encode_prepared_artifacts(&[PreparedMultiArtifact {
      fingerprint: prepared_fingerprint(&patterns)?,
      kind,
    }])?;
    let result = RegexSet::with_prepared(patterns, options, &artifact);

    assert!(
      result.is_err(),
      "dense artifacts must declare the expected pattern count"
    );
    Ok(())
  }

  #[test]
  fn prepared_regex_set_rejects_oversized_artifact_count() {
    let mut artifact = Vec::new();
    artifact.extend_from_slice(PREPARED_MAGIC);
    artifact.push(PREPARED_SCHEMA_VERSION);
    write_u32(&mut artifact, 3);

    let result = RegexSet::with_prepared(
      vec![String::from("foo")],
      Options::default(),
      &artifact,
    );

    assert!(result.is_err(), "artifact count must be bounded");
  }

  #[test]
  fn prepared_regex_set_rejects_meta_payload_lengths() {
    let mut artifact = Vec::new();
    artifact.extend_from_slice(PREPARED_MAGIC);
    artifact.push(PREPARED_SCHEMA_VERSION);
    write_u32(&mut artifact, 1);
    write_u64(&mut artifact, 0);
    artifact.push(PREPARED_KIND_META);
    write_u32(&mut artifact, 1);
    write_u32(&mut artifact, 0);

    let result = RegexSet::with_prepared(
      vec![String::from("foo")],
      Options::default(),
      &artifact,
    );

    assert!(
      result.is_err(),
      "meta artifacts must not declare payload bytes"
    );
  }

  #[test]
  fn prepared_load_only_skips_individual_fast_probe() {
    let pattern = "TOKEN\\d+";
    let capture = PreparedMode::Capture {
      artifacts: Vec::new(),
    };
    let optimistic_load = PreparedMode::Load {
      artifacts: Vec::new(),
      next: 0,
      fast_probe: FastProbeMode::OptimisticLoad,
    };
    let verified_load = PreparedMode::Load {
      artifacts: Vec::new(),
      next: 0,
      fast_probe: FastProbeMode::Verified,
    };

    assert!(!can_skip_individual_fast_probe(
      &PreparedMode::None,
      false,
      pattern
    ));
    assert!(!can_skip_individual_fast_probe(&capture, false, pattern));
    assert!(can_skip_individual_fast_probe(
      &optimistic_load,
      false,
      pattern
    ));
    assert!(!can_skip_individual_fast_probe(
      &optimistic_load,
      true,
      pattern
    ));
    assert!(!can_skip_individual_fast_probe(
      &verified_load,
      false,
      pattern
    ));
  }

  #[test]
  fn prepared_regex_set_skips_oversized_dense_artifacts() -> Result<()> {
    let options = Options::default();
    let patterns = vec![String::from(r"\w{20}")];
    let artifact = RegexSet::prepare(patterns.clone(), options)?;

    assert!(
      artifact.len() < 1024,
      "oversized dense DFAs should fall back to compact prepared markers"
    );

    let baseline = RegexSet::new(patterns.clone(), options)?;
    let prepared = RegexSet::with_prepared(patterns, options, &artifact)?;
    assert_eq!(
      baseline.find_iter_packed("abcdefghijklmnopqrst")?,
      prepared.find_iter_packed("abcdefghijklmnopqrst")?
    );
    Ok(())
  }
}
