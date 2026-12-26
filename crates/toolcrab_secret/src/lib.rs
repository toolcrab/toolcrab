//! Tells whether a copied text is likely a password, an API token or a private key: a PEM
//! header, known token shapes, a random-looking word judged by zxcvbn, and inside longer text
//! `password=…` lines, credential flags, credentials inside a `scheme://` link, embedded tokens
//! and long random mixes. Pure string logic, no UI and no platform code.
//!
//! It is a guess: word passphrases, letters-only random strings and human-made passwords
//! ("Summer2024!") are missed, and dense code without spaces can be flagged; the tests list
//! both kinds of mistake that are accepted.

use zxcvbn::matching::patterns::MatchPattern;

/// What `classify` thinks of a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    No,
    Likely(Reason),
}

/// Why a text is likely secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    KnownToken(TokenKind),
    /// A PEM `-----BEGIN … PRIVATE KEY-----` header anywhere in the text.
    PrivateKey,
    /// A random-looking mix of character classes that zxcvbn finds hard to guess.
    HighEntropy,
    /// A known token shape as one word of a longer text.
    EmbeddedToken(TokenKind),
    /// A credential key (`password`, `token`, …), a separator (`=`, `:`, `:=`, `=>`) and a value.
    CredentialAssignment,
    /// A credential flag (`--password`, `--token`, …) followed by a word.
    CredentialFlag,
    /// A word of `MIX_CHARS` that mixes letters, digits and symbols.
    RandomMix,
}

/// The provider shapes recognised by prefix and length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    GitHub,
    GitLab,
    /// `sk-…` keys (OpenAI, Anthropic and others).
    ApiKey,
    AwsAccessKey,
    Slack,
    Stripe,
    Jwt,
    Npm,
    GoogleApiKey,
}

/// Shorter or longer whitespace-free texts are not judged by entropy (tokens still are).
pub const MIN_CHARS: usize = 8;
pub const MAX_CHARS: usize = 64;

/// The length range of a `RandomMix` word, in characters.
pub const MIX_CHARS: std::ops::RangeInclusive<usize> = 20..=160;

/// Words that make a name a credential when they end it: `password`, `DB_PASSWORD`, `myToken`.
const CREDENTIAL_WORDS: &[&str] = &["password", "passwd", "pwd", "passphrase", "secret", "token"];

/// The words of `CREDENTIAL_WORDS` that count without a border before them: `PGPASSWORD`.
const UNMISTAKABLE_WORDS: &[&str] = &["password", "passwd", "passphrase"];

/// What a `key` must be to count: `api_key`, `privateKey` or `secretkey`, but not `sort_key` or
/// `public_key`.
const SECRET_KEY_KINDS: &[&str] = &[
    "api",
    "access",
    "secret",
    "private",
    "client",
    "auth",
    "encryption",
    "signing",
];

/// Unquoted values that say "on", "off" or "nothing", in any case.
const CONSTANTS: &[&str] = &["none", "null", "nil", "undefined", "true", "false"];

/// The types a password or a token commonly has in code.
const TYPE_WORDS: &[&str] = &[
    "string",
    "String",
    "String?",
    "str",
    "&str",
    "number",
    "int",
    "bool",
    "boolean",
    "Option<String>",
    "Option<&str>",
    "Optional[str]",
];

/// The objects that values are read from in code: `this.token`, `process.env.TOKEN`.
const CODE_ROOTS: &[&str] = &["this", "self", "process", "os", "env", "config", "settings"];

const QUOTES: [char; 2] = ['"', '\''];

/// 10^8 guesses: what zxcvbn charges for 8 random characters, and its own "score 3" boundary.
pub const MIN_GUESSES: u64 = 100_000_000;

/// Percent of the characters zxcvbn must leave unexplained (no word, date or keyboard run), so
/// identifiers made of words (`getUser2ById`) are not taken for random.
pub const MIN_RANDOM_PERCENT: usize = 75;

/// The most characters zxcvbn is asked about at once. Above it one text can be split in different
/// ways from call to call: zxcvbn keeps competing splits in hash maps, and their order matters
/// once four parts can beat one (13 characters) or the guess count saturates (about 20).
const PIECE_CHARS: usize = 12;

/// Shorter parts of a longer text (`v2`, `11`, `rc`) say nothing about it.
const MIN_PART_CHARS: usize = 3;

/// What `MIN_RANDOM_PERCENT` asks of the shortest text that is cut, so a name with one or two
/// technical parts (`x86`, `arm64`) is not taken for random.
const MIN_RANDOM_CHARS: usize = 10;

/// The verdict on `text` (surrounding whitespace ignored).
pub fn classify(text: &str) -> Verdict {
    let text = text.trim();
    if text.is_empty() {
        return Verdict::No;
    }
    if has_private_key(text) {
        return Verdict::Likely(Reason::PrivateKey);
    }
    if !text.contains(char::is_whitespace) {
        if let Some(kind) = known_token(text) {
            return Verdict::Likely(Reason::KnownToken(kind));
        }
        if is_random_word(text) {
            return Verdict::Likely(Reason::HighEntropy);
        }
    }
    if text.lines().any(has_credential_assignment) {
        return Verdict::Likely(Reason::CredentialAssignment);
    }
    if text.lines().any(has_credential_flag) {
        return Verdict::Likely(Reason::CredentialFlag);
    }
    if let Some(reason) = text.split_whitespace().find_map(url_credential) {
        return Verdict::Likely(reason);
    }
    let words = || {
        text.split_whitespace()
            .map(|word| word.trim_matches(|c: char| "\"'`,;()[]{}<>".contains(c)))
            .filter(|word| !is_url(word) && !is_uuid(word) && !is_email(word))
    };
    if let Some(kind) = words().find_map(token_in_prose) {
        return Verdict::Likely(Reason::EmbeddedToken(kind));
    }
    if words().any(|word| is_random_mix(word) && !is_excluded(word)) {
        return Verdict::Likely(Reason::RandomMix);
    }
    Verdict::No
}

/// One word of `MIN_CHARS..=MAX_CHARS` that zxcvbn finds hard to guess and mostly unexplained.
/// Longer than `PIECE_CHARS`, it is cut at joiners and then into runs of `PIECE_CHARS`; parts
/// under `MIN_PART_CHARS` are ignored, and of the rest at least `MIN_RANDOM_PERCENT` and
/// `MIN_RANDOM_CHARS` characters must belong to no word, date, sequence or keyboard run. In a text
/// that is `unlike_a_name` the joiners and the short parts are random too, except small letters
/// and digits (`v2`, `rs`), and more than `MIN_RANDOM_PERCENT` of the whole text is enough.
fn is_random_word(text: &str) -> bool {
    let length = text.chars().count();
    if !(MIN_CHARS..=MAX_CHARS).contains(&length) || is_excluded(text) {
        return false;
    }
    let classes = classes(text);
    if !(classes >= 3 || (length >= 16 && classes >= 2)) {
        return false;
    }
    if length <= PIECE_CHARS {
        let estimate = zxcvbn::zxcvbn(text, &[]);
        let random = unexplained(&estimate, |pattern| {
            matches!(pattern, MatchPattern::BruteForce)
        });
        return estimate.guesses() >= MIN_GUESSES && random * 100 >= MIN_RANDOM_PERCENT * length;
    }
    let (mut judged, mut random) = (0, 0);
    let mut random_between = text.chars().filter(|&c| is_joiner(c)).count();
    for part in text.split(is_joiner) {
        let part: Vec<char> = part.chars().collect();
        if part.len() < MIN_PART_CHARS {
            if !part.iter().all(|c| c.is_lowercase() || c.is_numeric()) {
                random_between += part.len();
            }
            continue;
        }
        judged += part.len();
        for piece in part.chunks(PIECE_CHARS) {
            let piece: String = piece.iter().collect();
            random += unexplained(&zxcvbn::zxcvbn(&piece, &[]), |pattern| match pattern {
                MatchPattern::BruteForce => true,
                // Too short to trust: most groups of four digits read as some day, month and year.
                MatchPattern::Date(_) => piece.len() < 6,
                _ => false,
            });
        }
    }
    (random >= MIN_RANDOM_CHARS && random * 100 >= MIN_RANDOM_PERCENT * judged)
        || (unlike_a_name(text) && (random + random_between) * 100 > MIN_RANDOM_PERCENT * length)
}

/// Whether `text` has what names, versions, slugs and dates joined by `is_joiner` rarely have: a
/// symbol other than the `+` of `1.3.0+build`, or a capital right after a small letter.
fn unlike_a_name(text: &str) -> bool {
    text.split('+').any(has_symbol)
        || text
            .chars()
            .zip(text.chars().skip(1))
            .any(|(c, next)| c.is_lowercase() && next.is_uppercase())
}

/// How many characters of the judged text lie in parts whose pattern is `random`.
fn unexplained(estimate: &zxcvbn::Entropy, random: impl Fn(&MatchPattern) -> bool) -> usize {
    estimate
        .sequence()
        .iter()
        .filter(|part| random(&part.pattern))
        .map(|part| part.token.chars().count())
        .sum()
}

/// What joins the parts of identifiers, versions, file names and paths.
fn is_joiner(c: char) -> bool {
    matches!(c, '-' | '_' | '.' | '/')
}

/// Whether `word` has a symbol that is no joiner and no part of a retina mark.
fn has_symbol(word: &str) -> bool {
    before_retina_mark(word)
        .unwrap_or(word)
        .chars()
        .any(|c| !c.is_alphanumeric() && !is_joiner(c))
}

/// `MIX_CHARS` characters that mix letters, digits and symbols. Joiners do not count as symbols,
/// so identifiers, versions, file names and paths pass, with a retina mark too.
fn is_random_mix(word: &str) -> bool {
    let length = word.chars().count();
    let has_letter = word.chars().any(char::is_alphabetic);
    let has_digit = word.chars().any(|c| c.is_ascii_digit());
    MIX_CHARS.contains(&length) && has_letter && has_digit && has_symbol(word)
}

/// `img/logo` of `img/logo@2x.png` or `img/logo@1.5x.png`, also with a dot after it.
fn before_retina_mark(word: &str) -> Option<&str> {
    let (name, mark) = word.trim_end_matches('.').rsplit_once('@')?;
    let (scale, extension) = mark.split_once("x.")?;
    let is_scale = scale.starts_with(|c: char| c.is_ascii_digit())
        && scale.chars().all(|c| c.is_ascii_digit() || c == '.');
    let is_extension =
        (3..=5).contains(&extension.len()) && extension.chars().all(|c| c.is_ascii_alphanumeric());
    (is_scale && is_extension).then_some(name)
}

/// A credential key, a separator and a value: the value is the last word on the line, or
/// `is_value_before_more` tells it from prose like "password: click the link below".
fn has_credential_assignment(line: &str) -> bool {
    // ASCII lowercase keeps byte offsets equal to the original line.
    let lower = line.to_ascii_lowercase();
    let is_mark = |c: char| "\"',;".contains(c);
    let trimmed = line.trim_end().trim_end_matches(is_mark);
    let last_space = trimmed.rfind(char::is_whitespace);
    CREDENTIAL_WORDS.iter().chain(&["key"]).any(|word| {
        // Kept from match to match: a scan of the whole argument for each one is quadratic.
        let (mut scanned, mut argument_start, mut is_in_link) = (0, 0, false);
        lower.match_indices(word).any(|(start, _)| {
            let after_word = &line[start + word.len()..];
            let number = after_word.len() - without_number(after_word).len();
            let (name, after_key) = line.split_at(start + word.len() + number);
            if !is_credential_name(name) {
                return false;
            }
            let Some(rest) = after_separator(after_key) else {
                return false;
            };
            let separator = &after_key[..after_key.len() - rest.len()];
            let unscanned = &line[scanned..start];
            let argument = unscanned
                .rsplit(|c: char| QUOTES.contains(&c) || c.is_whitespace())
                .next()
                .unwrap_or_default();
            if argument.len() < unscanned.len() {
                argument_start = start - argument.len();
                is_in_link = false;
            }
            is_in_link |= argument.contains("://");
            scanned = start;
            let is_argument = is_in_link || line[argument_start..start].starts_with("--");
            if is_empty_before_space(separator, rest, is_argument)
                || is_no_password(name, rest, is_argument)
            {
                return false;
            }
            let last = trimmed
                .get(line.len() - rest.len()..)
                .unwrap_or_default()
                .trim_start()
                .trim_start_matches(is_mark);
            let is_last_word = !last.is_empty()
                && last_space.is_none_or(|space| space < trimmed.len() - last.len());
            // `url_credential` judges the rest of a link.
            let value = if is_in_link && is_last_word {
                // Only `;` ends a value of `jdbc:sqlserver://host;user=sa;password=…`.
                let is_after_semicolon = key_start(name).0.ends_with(';');
                last.split(|c| c == ';' || (!is_after_semicolon && matches!(c, '&' | '#')))
                    .next()
                    .unwrap_or_default()
            } else {
                last
            };
            (is_last_word && !is_placeholder(value) && !is_placeholder_in_prose(value))
                || (!is_in_link && is_value_before_more(separator, rest))
        })
    })
}

/// Whether the space after `key=` leaves the value empty. It always does in an `argument` (a flag
/// or a link). Elsewhere config files drop that space, so `password= hunter2` has a value, but
/// `password= host=db` goes on with the next pair, unless that is a random word with a symbol
/// after its `=` and no address, date or path there.
fn is_empty_before_space(separator: &str, rest: &str, is_argument: bool) -> bool {
    if !rest.starts_with(char::is_whitespace) {
        return false;
    }
    let next = rest.trim_start();
    let is_pair = || {
        let word = next.split(char::is_whitespace).next().unwrap_or_default();
        let pair = word.trim_end_matches([',', ';']);
        let value = pair.split_once('=').map_or("", |(_, value)| value);
        let value = value.trim_matches(QUOTES);
        let is_password = has_symbol(value) && !is_excluded(value) && is_random_word(pair);
        // Base64 ends in `=` too.
        starts_with_pair(word, false) && !pair.ends_with('=') && !is_password
    };
    separator.ends_with('=')
        && !separator.contains(char::is_whitespace)
        && !next.starts_with(QUOTES)
        && (is_argument || is_pair())
}

/// Whether `rest` starts with a value although it is more than one word. `separator` is all that
/// stands between the key and `rest`. True for
/// - `key=value` without spaces and `"key": "value"`, whatever follows;
/// - another quoted value, spaces inside allowed, or a word after `=`, when the line ends there
///   or a comment or the next pair follows;
/// - a word after `:`, when a comment follows.
fn is_value_before_more(separator: &str, rest: &str) -> bool {
    // `==`, and the `=>` of a function.
    if rest.starts_with(['=', '>']) {
        return false;
    }
    let is_colon = separator.ends_with(':');
    let is_attached = !separator.contains(char::is_whitespace);
    let is_spaced = rest.starts_with(char::is_whitespace);
    let start = rest.trim_start();
    let quoted = quoted_value(start);
    let (value, after) = quoted.unwrap_or_else(|| first_value(start));
    // A template, a tag or a command: `${{ secrets.X }}`, `<your password>`, `$(cat file)`.
    let is_expression = value.contains(char::is_whitespace)
        && ["<", "{", "[", "`", "${", "$("]
            .iter()
            .any(|open| value.starts_with(open));
    let plain = value
        .trim()
        .trim_matches(QUOTES)
        .trim_end_matches(|c| ".:!?…)`".contains(c));
    let is_constant = CONSTANTS
        .iter()
        .any(|constant| plain.eq_ignore_ascii_case(constant));
    if is_expression || is_constant || is_placeholder(plain) {
        return false;
    }
    if (is_attached && !is_spaced && !is_colon)
        || (quoted.is_some() && separator.starts_with(QUOTES))
    {
        return true;
    }
    let after = after.trim_start_matches(|c: char| {
        c.is_whitespace() || ",;".contains(c) || (quoted.is_some() && "\"')]}[{".contains(c))
    });
    let is_prose = is_colon && quoted.is_none();
    if let Some(comment) = after.strip_prefix('#').or_else(|| after.strip_prefix("//")) {
        return !is_prose || comment.is_empty() || comment.starts_with(char::is_whitespace);
    }
    !is_prose && (after.is_empty() || starts_with_pair(after, quoted.is_some()))
}

/// Whether the value `rest` starts with cannot be a password. A password that is exactly `true`,
/// `string` or the name of its own key is given up, and one that reads as code. An `argument` (a
/// flag or a link) holds plain text, so only a constant is excluded there.
fn is_no_password(name: &str, rest: &str, is_argument: bool) -> bool {
    let text = rest.trim_start();
    if let Some((value, _)) = quoted_value(text) {
        return !is_argument && is_sentence(value);
    }
    if rest.starts_with(char::is_whitespace) && is_comment(text) {
        return true;
    }
    let is_constant = CONSTANTS.iter().any(|constant| {
        text.split_at_checked(constant.len())
            .is_some_and(|(word, after)| word.eq_ignore_ascii_case(constant) && is_value_end(after))
    });
    is_constant || (!is_argument && is_code(name, text))
}

/// `#` or `//` with nothing or a space behind it. `#Sunshine` may be a password.
fn is_comment(text: &str) -> bool {
    text.strip_prefix('#')
        .or_else(|| text.strip_prefix("//"))
        .is_some_and(|comment| comment.is_empty() || comment.starts_with(char::is_whitespace))
}

fn is_sentence_mark(c: char) -> bool {
    ".!?…:".contains(c)
}

/// Three or more words of letters only that end in a mark, or start with a capital and go on in
/// small letters. `correct horse battery staple` and `Correct Horse Battery Staple` are likely
/// passphrases.
fn is_sentence(text: &str) -> bool {
    let text = text.trim();
    let body = text.trim_end_matches(is_sentence_mark);
    let words = || body.split_whitespace();
    let has_capital_start = body.starts_with(char::is_uppercase)
        && words()
            .skip(1)
            .any(|word| word.starts_with(char::is_lowercase));
    words().count() >= 3
        && words().all(|word| word.chars().all(char::is_alphabetic))
        && (body.len() < text.len() || has_capital_start)
}

/// Whether `text` starts with a type, the name of the key itself (`token=token`), or a call or a
/// member that the key or its own words show to be code.
fn is_code(name: &str, text: &str) -> bool {
    let (before, key) = key_start(name);
    TYPE_WORDS
        .iter()
        .chain([&key])
        .any(|word| text.strip_prefix(word).is_some_and(is_value_end))
        || call_or_member(text).is_some_and(|code| is_declared(before) || reads_as_code(key, code))
}

/// `name` cut before the key it ends in: `self.` and `api_key`.
fn key_start(name: &str) -> (&str, &str) {
    let before = name.trim_end_matches(|c: char| c.is_alphanumeric() || "_-".contains(c));
    (before, &name[before.len()..])
}

/// Whether only code has `before` in front of a key: `let `, `self.`.
fn is_declared(before: &str) -> bool {
    let word = before.trim_end();
    let owner = if word.len() < before.len() {
        ["const", "let", "var", "mut"]
            .iter()
            .find_map(|keyword| word.strip_suffix(keyword))
    } else {
        ["this.", "self."]
            .iter()
            .find_map(|object| word.strip_suffix(object))
    };
    owner.is_some_and(|rest| !rest.ends_with(|c: char| c.is_alphanumeric() || "_-.".contains(c)))
}

/// Whether a call or a member is code by its own words. `Welcome.Home` and `Welcome(1)` have the
/// same shape and are likely passwords, so it takes one of
/// - a start in `CODE_ROOTS`: `config.get(key)`;
/// - the name of the key at the end: `user.token`;
/// - `::`, a quoted argument or a list of arguments;
/// - empty brackets after a name of more than one word: `getToken()`, `text.trim()`.
fn reads_as_code(key: &str, code: &str) -> bool {
    let starts_small = code.starts_with(char::is_lowercase);
    let (path, arguments) = match code.split_once('(') {
        Some((path, arguments)) => (path, Some(arguments)),
        None => (code, None),
    };
    let has_root = path
        .split_once('.')
        .is_some_and(|(root, _)| CODE_ROOTS.contains(&root));
    has_root
        || match arguments {
            None => starts_small && path.rsplit('.').next() == Some(key),
            Some(arguments) => {
                let is_list = arguments.contains(", ")
                    && arguments
                        .split(", ")
                        .all(|argument| !argument.contains(char::is_whitespace));
                path.contains("::")
                    || quoted_value(arguments).is_some()
                    || is_list
                    || (arguments.starts_with(')')
                        && starts_small
                        && !path.chars().all(char::is_lowercase))
            }
        }
}

/// The call or the member `text` starts with: `getToken(a, b)`, `env.get("X").trim()`,
/// `this.token`, `process.env.TOKEN`. Names with a digit do not count, nor do four words joined by
/// dots: both are likely passwords.
fn call_or_member(text: &str) -> Option<&str> {
    let mut depth = 0_usize;
    let end = text
        .find(|c: char| {
            match c {
                '(' => depth += 1,
                ')' if depth > 0 => depth -= 1,
                _ => return depth == 0 && !(c.is_alphabetic() || "_.:".contains(c)),
            }
            false
        })
        .unwrap_or(text.len());
    let (code, after) = text.split_at(end);
    let is_name = |name: &str| !name.is_empty() && !name.contains(':');
    let is_code = match code.split_once('(') {
        // `P(ass)word` is no call.
        Some((function, arguments)) => {
            depth == 0
                && function
                    .split("::")
                    .flat_map(|path| path.split('.'))
                    .all(is_name)
                && !arguments
                    .split(')')
                    .skip(1)
                    .any(|next| next.starts_with(char::is_alphabetic))
        }
        None => (2..=3).contains(&code.split('.').count()) && code.split('.').all(is_name),
    };
    (is_code && is_value_end(after)).then_some(code)
}

/// Whether a value is over where `after` starts: at the end of the line, a space, or closing
/// punctuation with nothing or the next pair behind it. `password=true,x9` goes on.
fn is_value_end(after: &str) -> bool {
    let next = after.trim_start_matches(|c: char| ")]}>\"'`,;:&".contains(c));
    next.is_empty()
        || next.starts_with(char::is_whitespace)
        || (next.len() < after.len() && starts_with_pair(next, true))
}

/// The text between the quote `text` starts with and the next one, and what follows it.
fn quoted_value(text: &str) -> Option<(&str, &str)> {
    let quote = text.chars().next().filter(|c| QUOTES.contains(c))?;
    let inner = &text[1..];
    let (end, _) = inner
        .match_indices(quote)
        .find(|(end, _)| !inner[..*end].ends_with('\\'))?;
    Some((&inner[..end], &inner[end + 1..]))
}

/// The first word of `text`, cut at `&`, `;` and `,`, and what follows it. A bracket at its start
/// is kept whole; one that never closes takes the rest of the line.
fn first_value(text: &str) -> (&str, &str) {
    const BRACKETS: [(&str, char); 6] = [
        ("<", '>'),
        ("{", '}'),
        ("[", ']'),
        ("`", '`'),
        ("${", '}'),
        ("$(", ')'),
    ];
    let bracket = BRACKETS.iter().find(|(open, _)| text.starts_with(open));
    let closed = bracket.map_or(0, |(open, close)| {
        text[open.len()..]
            .find(*close)
            .map_or(text.len(), |end| open.len() + end)
    });
    let end = text[closed..]
        .find(|c: char| c.is_whitespace() || "&;,".contains(c))
        .map_or(text.len(), |end| closed + end);
    text.split_at(end)
}

/// `key=…`, and with `colon` also `key: …`; the key may end in a quote.
fn starts_with_pair(text: &str, colon: bool) -> bool {
    let after_key = text.trim_start_matches(|c: char| c.is_alphanumeric() || "_-.".contains(c));
    let separator =
        after_key.trim_start_matches(|c: char| QUOTES.contains(&c) || c.is_whitespace());
    after_key.len() < text.len()
        && ((separator.starts_with('=') && !separator.starts_with("=="))
            || (colon && separator.starts_with(':')))
}

/// What follows the `=`, `:`, `:=` or `=>` after a key. `=>` needs quotes around the key or the
/// value: `token => token.id` is a function.
fn after_separator(after_key: &str) -> Option<&str> {
    let separator =
        after_key.trim_start_matches(|c: char| QUOTES.contains(&c) || c.is_whitespace());
    if let Some(value) = separator.strip_prefix("=>")
        && (after_key.starts_with(QUOTES) || value.trim_start().starts_with(QUOTES))
    {
        return Some(value);
    }
    separator
        .strip_prefix(":=")
        .or_else(|| separator.strip_prefix(['=', ':']))
}

/// `text` without the number it starts with, which may stand after a joiner: `_2`, `1`.
fn without_number(text: &str) -> &str {
    let digits = text.strip_prefix(['_', '-', '.']).unwrap_or(text);
    let rest = digits.trim_start_matches(|c: char| c.is_ascii_digit());
    if rest.len() < digits.len() {
        rest
    } else {
        text
    }
}

/// Whether the last word of `name` is one of `CREDENTIAL_WORDS`, or its last two are one of
/// `SECRET_KEY_KINDS` and `key`: `access_token`, `X-Api-Key`, `clientSecret`, but not `mytoken`.
/// A number after them is ignored: `API_KEY_2`.
fn is_credential_name(name: &str) -> bool {
    let unnumbered = name.trim_end_matches(|c: char| c.is_ascii_digit());
    let name = if unnumbered.len() < name.len() {
        without_joiner(unnumbered)
    } else {
        name
    };
    let ends_with_one_of = |name: &str, words: &[&str]| {
        words
            .iter()
            .any(|word| strip_last_word(name, word).is_some())
    };
    ends_with_one_of(name, CREDENTIAL_WORDS)
        || UNMISTAKABLE_WORDS.iter().any(|word| {
            // `NOPASSWD: ALL` of sudoers.
            strip_end(name, word).is_some_and(|before| strip_last_word(before, "no").is_none())
        })
        || strip_end(name, "key")
            .is_some_and(|kind| ends_with_one_of(without_joiner(kind), SECRET_KEY_KINDS))
}

/// `name` without the one `_`, `-` or `.` it may end in.
fn without_joiner(name: &str) -> &str {
    name.strip_suffix(['_', '-', '.']).unwrap_or(name)
}

/// What stands before `word` (ASCII, any case) at the end of `name`.
fn strip_end<'a>(name: &'a str, word: &str) -> Option<&'a str> {
    let (before, last) = name.split_at_checked(name.len().checked_sub(word.len())?)?;
    last.eq_ignore_ascii_case(word).then_some(before)
}

/// `strip_end`, when `word` is a whole word: it starts after a character that is no letter, or
/// with a capital after a small letter.
fn strip_last_word<'a>(name: &'a str, word: &str) -> Option<&'a str> {
    strip_end(name, word).filter(|before| {
        !before.ends_with(char::is_alphabetic)
            || (before.ends_with(char::is_lowercase)
                && name[before.len()..].starts_with(char::is_uppercase))
    })
}

/// A template stand-in rather than a value: `<password>`, `{{token}}`, `{password}`, `${VAR}`,
/// `${db.pass}`, `${{secrets.X}}`, `$VAR`, `%VAR%`, `%s`, `****`, `xxx`. Only a plain name counts
/// inside brackets: `${VAR:-default}`, `<b>…</b>` and `{"k":"v"}` hold real values. Closing
/// brackets the value does not open belong to a mapping around it and are ignored.
fn is_placeholder(value: &str) -> bool {
    let value = drop_unopened_closers(value);
    let inner = |open: &str, close: &str| value.strip_prefix(open)?.strip_suffix(close);
    let plain_name = |name: &str, extra: &str| {
        name.chars().any(char::is_alphanumeric)
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || extra.contains(c))
    };
    let env_name = |name: &str| {
        name.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
            && name.chars().any(|c| c.is_ascii_uppercase())
            && name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    };
    let bracket_name = |name: &str| plain_name(name, "-. ");
    value.is_empty()
        || inner("<", ">").is_some_and(bracket_name)
        || inner("{{", "}}").is_some_and(bracket_name)
        || inner("{", "}").is_some_and(bracket_name)
        || inner("${{", "}}").is_some_and(|name| plain_name(name, "."))
        || inner("${", "}").is_some_and(|name| plain_name(name, "."))
        || value.strip_prefix('$').is_some_and(env_name)
        || inner("%", "%").is_some_and(env_name)
        || value == "%s"
        || (!value.is_empty() && value.chars().all(|c| c == '*'))
        || (value.len() >= 3 && value.chars().all(|c| matches!(c, 'x' | 'X')))
}

/// A placeholder with the end of a sentence, a quote or a bracket behind it: `<token>).`.
fn is_placeholder_in_prose(value: &str) -> bool {
    let value = without_closers(value);
    !value.is_empty() && is_placeholder(value)
}

/// `text` without the punctuation at its end. The `}` or `>` of a bracket that the value after the
/// last `=` opens stays: `?token=${TOKEN}` of `?token=${TOKEN}).`.
fn without_closers(text: &str) -> &str {
    let kept = text.trim_end_matches(|c: char| "\"'`,;:.()[]{}<>".contains(c));
    let value = kept.rfind('=').map_or(0, |equals| equals + 1);
    let unclosed = |open: char, close: char| {
        let count = |bracket: char| kept[value..].matches(bracket).count();
        count(open).saturating_sub(count(close))
    };
    let (mut braces, mut angles) = (unclosed('{', '}'), unclosed('<', '>'));
    let own_closers = text[kept.len()..]
        .chars()
        .take_while(|close| {
            let left = match close {
                '}' => &mut braces,
                '>' => &mut angles,
                _ => return false,
            };
            let is_own = *left > 0;
            *left = left.saturating_sub(1);
            is_own
        })
        .count();
    &text[..kept.len() + own_closers]
}

/// `value` without the trailing `}` / `]` it does not open, and the quotes before them: the end
/// of a one-line mapping such as `{"token": "{{token}}"}`.
fn drop_unopened_closers(mut value: &str) -> &str {
    let unopened = |open: char, close: char| {
        let count = |bracket: char| value.matches(bracket).count();
        count(close).saturating_sub(count(open))
    };
    let (mut braces, mut squares) = (unopened('{', '}'), unopened('[', ']'));
    loop {
        let left = match value.chars().next_back() {
            Some('}') => &mut braces,
            Some(']') => &mut squares,
            _ => return value,
        };
        if *left == 0 {
            return value;
        }
        *left -= 1;
        value = value[..value.len() - 1].trim_end_matches(['"', '\'']);
    }
}

/// Credentials in the first `scheme://` link of `word`: `user:password@` or a token as the
/// userinfo, a known token in the path, query or fragment, or a query pair with a credential
/// key. Path and query parts are not judged by randomness: ids and hashes there are ordinary.
fn url_credential(word: &str) -> Option<Reason> {
    // No closer holds a `/`, so the place stays the same.
    let separator = word.find("://")?;
    let word = without_closers(word);
    let scheme = word[..separator]
        .rsplit(|c: char| !(c.is_ascii_alphanumeric() || "+-.".contains(c)))
        .next()?;
    if !scheme.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let rest = &word[separator + 3..];
    let (authority, tail) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    if let Some((userinfo, _host)) = authority.rsplit_once('@') {
        if let Some(kind) = userinfo.split(':').find_map(known_token) {
            return Some(Reason::EmbeddedToken(kind));
        }
        match userinfo.split_once(':') {
            Some((_, password)) if !password.is_empty() && !is_placeholder(password) => {
                return Some(Reason::CredentialAssignment);
            }
            None if is_random_word(userinfo) => return Some(Reason::HighEntropy),
            _ => {}
        }
    }
    tail.split(['/', '?', '#', '&', ';']).find_map(|part| {
        let (key, value) = part.split_once('=').unwrap_or(("", part));
        if let Some(kind) = token_in_prose(value) {
            Some(Reason::EmbeddedToken(kind))
        } else if is_credential_name(key) && !value.is_empty() && !is_placeholder(value) {
            Some(Reason::CredentialAssignment)
        } else {
            None
        }
    })
}

/// `--password VALUE` on one line.
fn has_credential_flag(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    words.windows(2).any(|pair| is_credential_flag(pair[0]))
}

/// `--password`, `--client-secret`; not `--type=password`, nor `--no-password`, which takes no
/// value.
fn is_credential_flag(word: &str) -> bool {
    word.strip_prefix("--").is_some_and(|name| {
        name.chars()
            .all(|c| c.is_alphanumeric() || "_-.".contains(c))
            && !name.to_ascii_lowercase().starts_with("no-")
            && is_credential_name(name)
    })
}

/// A `-----BEGIN <label>-----` header on one line whose label names a private key.
fn has_private_key(text: &str) -> bool {
    const BEGIN: &str = "-----BEGIN ";
    text.match_indices(BEGIN).any(|(start, _)| {
        let rest = &text[start + BEGIN.len()..];
        rest.find("-----")
            .map(|end| &rest[..end])
            .is_some_and(|label| !label.contains('\n') && label.contains("PRIVATE KEY"))
    })
}

/// A known token between quotes or brackets, or at the end of a sentence. Only the ends are cut:
/// a JWT keeps its inner dots, and `sk-1.2.3.` stays a version.
fn token_in_prose(word: &str) -> Option<TokenKind> {
    const OPENERS: &str = "\"'`([{<“”„‘’‚«»";
    const CLOSERS: &str = "\"'`)]}>“”‘’«».,;:!?…";
    known_token(
        word.trim_start_matches(|c| OPENERS.contains(c))
            .trim_end_matches(|c| CLOSERS.contains(c)),
    )
}

fn known_token(text: &str) -> Option<TokenKind> {
    let alnum = |tail: &str| tail.chars().all(|c| c.is_ascii_alphanumeric());
    let word = |tail: &str| {
        tail.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    let tail_of = |prefixes: &[&str]| prefixes.iter().find_map(|p| text.strip_prefix(p));

    if let Some(tail) = tail_of(&["ghp_", "gho_", "ghu_", "ghs_", "ghr_"])
        && tail.len() >= 30
        && word(tail)
    {
        return Some(TokenKind::GitHub);
    }
    if let Some(tail) = tail_of(&["github_pat_"])
        && tail.len() >= 20
        && word(tail)
    {
        return Some(TokenKind::GitHub);
    }
    // 20 characters, or a longer body with `.<version>.<checksum>` after it.
    if let Some(tail) = tail_of(&["glpat-"])
        && tail.find('.').unwrap_or(tail.len()) >= 20
        && tail.split('.').all(word)
    {
        return Some(TokenKind::GitLab);
    }
    if let Some(tail) = tail_of(&["sk-"])
        && tail.len() >= 20
        && word(tail)
    {
        return Some(TokenKind::ApiKey);
    }
    if let Some(tail) = tail_of(&["AKIA", "ASIA"])
        && tail.len() == 16
        && tail
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Some(TokenKind::AwsAccessKey);
    }
    if let Some(tail) = tail_of(&["xoxb-", "xoxa-", "xoxp-", "xoxr-", "xoxs-"])
        && tail.len() >= 10
        && word(tail)
    {
        return Some(TokenKind::Slack);
    }
    // `xapp-1-…`; `xapp-gtk3-module` is a package.
    if let Some(tail) = tail_of(&["xapp-"])
        && tail.len() >= 10
        && tail.starts_with(|c: char| c.is_ascii_digit())
        && word(tail)
    {
        return Some(TokenKind::Slack);
    }
    if let Some(tail) = tail_of(&["sk_live_", "rk_live_", "sk_test_", "rk_test_", "whsec_"])
        && tail.len() >= 16
        && alnum(tail)
    {
        return Some(TokenKind::Stripe);
    }
    if is_jwt(text) {
        return Some(TokenKind::Jwt);
    }
    if let Some(tail) = tail_of(&["npm_"])
        && tail.len() >= 30
        && alnum(tail)
    {
        return Some(TokenKind::Npm);
    }
    if let Some(tail) = tail_of(&["AIza"])
        && tail.len() == 35
        && word(tail)
    {
        return Some(TokenKind::GoogleApiKey);
    }
    None
}

/// Three base64url parts of 4+ characters, the header starting with `eyJ` (`{"`).
fn is_jwt(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    text.starts_with("eyJ")
        && parts.len() == 3
        && parts.iter().all(|part| {
            part.len() >= 4
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '='))
        })
}

/// Shapes that mix characters but are rarely secret.
fn is_excluded(text: &str) -> bool {
    is_url(text)
        || is_email(text)
        || is_path(text)
        || is_numeric(text)
        || is_uuid(text)
        || is_hex(text)
        || is_colour(text)
        || is_identifier(text)
        || is_name_and_number(text)
        || is_file_name(text)
        || is_domain(text)
}

fn is_url(text: &str) -> bool {
    text.contains("://") || text.to_ascii_lowercase().starts_with("www.")
}

fn is_email(text: &str) -> bool {
    let Some((name, domain)) = text.split_once('@') else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || "._%+-".contains(c))
        && is_domain(domain)
}

fn is_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    let drive =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    drive || ["/", "~/", "./", "../"].iter().any(|p| text.starts_with(p))
}

/// Digits with separators: phone numbers, dates, times, IPv4, versions (also `v1.2.3`).
fn is_numeric(text: &str) -> bool {
    let rest = text.strip_prefix(['v', 'V']).unwrap_or(text);
    rest.starts_with(|c: char| c.is_ascii_digit() || "+(".contains(c))
        && rest.chars().any(|c| c.is_ascii_digit())
        && rest
            .chars()
            .all(|c| c.is_ascii_digit() || "+-./:()_,#".contains(c))
}

/// `8-4-4-4-12` hex digits.
fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Hashes and commit ids (7 to 64 hex digits, also after `0x`), and IPv6 addresses.
fn is_hex(text: &str) -> bool {
    let digits = text.strip_prefix("0x").unwrap_or(text);
    let hash = (7..=64).contains(&digits.len()) && digits.chars().all(|c| c.is_ascii_hexdigit());
    let ipv6 =
        text.matches(':').count() >= 2 && text.chars().all(|c| c.is_ascii_hexdigit() || c == ':');
    hash || ipv6
}

/// `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`.
fn is_colour(text: &str) -> bool {
    text.strip_prefix('#').is_some_and(|hex| {
        [3, 4, 6, 8].contains(&hex.len()) && hex.chars().all(|c| c.is_ascii_hexdigit())
    })
}

/// Letters only, or letters joined by `_`, `-`, `.`: words, camelCase, snake_case, kebab-case,
/// dotted.names.
fn is_identifier(text: &str) -> bool {
    text.chars().any(char::is_alphabetic)
        && text
            .chars()
            .all(|c| c.is_alphabetic() || matches!(c, '_' | '-' | '.'))
}

/// A name then a number or version: `JIRA-4521`, `toolcrab-0.1.0`, `TLSv1.3`, `node@18.17.1`.
fn is_name_and_number(text: &str) -> bool {
    let Some(split) = text.find(|c: char| c.is_ascii_digit()) else {
        return false;
    };
    let (name, number) = text.split_at(split);
    name.chars().any(char::is_alphabetic)
        && name
            .chars()
            .all(|c| c.is_alphabetic() || "-_.@:".contains(c))
        && number
            .chars()
            .all(|c| c.is_ascii_digit() || "-_.".contains(c))
}

/// `stem.ext`: a plain stem and a 1–5 character extension in one case (`README.md`, `IMG.JPG`).
fn is_file_name(text: &str) -> bool {
    let Some((stem, extension)) = text.rsplit_once('.') else {
        return false;
    };
    let one_case = extension
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        || extension
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    !stem.is_empty()
        && stem
            .chars()
            .all(|c| c.is_alphanumeric() || "_-.".contains(c))
        && (1..=5).contains(&extension.len())
        && extension.starts_with(|c: char| c.is_ascii_alphabetic())
        && one_case
}

/// Two or more dot-separated labels ending in a letters-only top-level label in one case.
fn is_domain(text: &str) -> bool {
    let labels: Vec<&str> = text.split('.').collect();
    let Some(top) = labels.last() else {
        return false;
    };
    let top_ok = top.len() >= 2
        && (top.chars().all(|c| c.is_ascii_lowercase())
            || top.chars().all(|c| c.is_ascii_uppercase()));
    labels.len() >= 2
        && top_ok
        && labels.iter().all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

/// How many of lower, upper, digit and symbol (anything else) appear.
fn classes(text: &str) -> usize {
    let (mut lower, mut upper, mut digit, mut symbol) = (false, false, false, false);
    for c in text.chars() {
        if c.is_lowercase() {
            lower = true;
        } else if c.is_uppercase() {
            upper = true;
        } else if c.is_numeric() {
            digit = true;
        } else {
            symbol = true;
        }
    }
    [lower, upper, digit, symbol]
        .into_iter()
        .filter(|&b| b)
        .count()
}

#[cfg(test)]
mod tests;
