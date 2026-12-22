//! Marks the words of a code block the way the web's highlighter does. Galley shows code in ink, weight and quiet grey only, so
//! four styles are enough and a scanner with word lists replaces a grammar per language.
use serde::{Deserialize, Serialize};
use std::ops::Range;

pub const BOLD: u8 = 1;
pub const QUIET: u8 = 2;
pub const ITALIC: u8 = 4;
pub const DELETED: u8 = 8;

/// Longer code stays plain.
const LIMIT: usize = 200_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub range: Range<u32>,
    pub style: u8,
}

// Bold words, then quiet ones.
const BASH: [&str; 2] = ["if then else elif fi time for while until in do done case esac coproc function select break cd continue eval exec exit \
    export getopts hash pwd readonly return shift test times trap umask unset alias bind builtin caller command declare \
    echo enable help let local logout mapfile printf read readarray source sudo type typeset ulimit unalias set shopt \
    autoload bg bindkey bye cap chdir clone comparguments compcall compctl compdescribe compfiles compgroups compquote \
    comptags comptry compvalues dirs disable disown echotc echoti emulate fc fg float functions getcap getln history \
    integer jobs kill limit log noglob popd print pushd pushln rehash sched setcap setopt stat suspend ttyctl unfunction \
    unhash unlimit unsetopt vared wait whence where which zcompile zformat zftp zle zmodload zparseopts zprof zpty \
    zregexparse zsocket zstyle ztcp chcon chgrp chown chmod cp dd df dir dircolors ln ls mkdir mkfifo mknod mktemp mv \
    realpath rm rmdir shred sync touch truncate vdir b2sum base32 base64 cat cksum comm csplit cut expand fmt fold head \
    join md5sum nl numfmt od paste ptx pr sha1sum sha224sum sha256sum sha384sum sha512sum shuf sort split sum tac tail tr \
    tsort unexpand uniq wc arch basename chroot date dirname du env expr factor groups hostid id link logname nice nohup \
    nproc pathchk pinky printenv readlink runcon seq sleep stdbuf stty tee timeout tty uname unlink uptime users who \
    whoami yes",
    "true false"];
const GO: [&str; 2] = ["break case chan const continue default defer else fallthrough for func go goto if import interface map package range \
    return select struct switch type var append cap close complex copy imag len make new panic print println real recover \
    delete",
    "true false iota nil bool byte complex64 complex128 error float32 float64 int8 int16 int32 int64 string uint8 uint16 \
    uint32 uint64 int uint uintptr rune"];
const PYTHON: [&str; 2] = ["and as assert async await break case class continue def del elif else except finally for from global if import in is \
    lambda lazy match nonlocal not or pass raise return try while with yield __import__ abs aiter all anext any ascii bin \
    bool breakpoint bytearray bytes callable chr classmethod compile complex delattr dict dir divmod enumerate eval exec \
    filter float format frozendict frozenset getattr globals hasattr hash help hex id input int isinstance issubclass iter \
    len list locals map max memoryview min next object oct open ord pow print property range repr reversed round sentinel \
    set setattr slice sorted staticmethod str sum super tuple type vars zip",
    "__debug__ Ellipsis False None NotImplemented True Any Callable Coroutine Dict List Literal Generic Optional Sequence \
    Set Tuple Type Union"];
const RUST: [&str; 2] = ["abstract as async await become box break const continue crate do dyn else enum extern false final fn for if impl in \
    let loop macro match mod move mut override priv pub raw ref return self Self static struct super trait true try type \
    typeof union unsafe unsized use virtual where while yield drop  Copy Send Sized Sync Drop Fn FnMut FnOnce ToOwned \
    Clone Debug PartialEq PartialOrd Eq Ord AsRef AsMut Into From Default Iterator Extend IntoIterator DoubleEndedIterator \
    ExactSizeIterator SliceConcatExt ToString assert! assert_eq! bitflags! bytes! cfg! col! concat! concat_idents! \
    debug_assert! debug_assert_eq! env! eprintln! panic! file! format! format_args! include_bytes! include_str! line! \
    local_data_key! module_path! option_env! print! println! select! stringify! try! unimplemented! unreachable! vec! \
    write! writeln! macro_rules! assert_ne! debug_assert_ne!",
    "true false Some None Ok Err i8 i16 i32 i64 i128 isize u8 u16 u32 u64 u128 usize f16 f32 f64 f128 str char bool Box \
    Option Result String Vec"];
const SQL: [&str; 2] = ["all allocate alter and any are array array_max_cardinality as asensitive asymmetric at atomic authorization begin \
    begin_frame begin_partition between bigint binary blob boolean both by call called cardinality cascaded case char \
    char_length character character_length check classifier clob close collate collect column commit condition connect \
    constraint contains convert copy corresponding create cross cube current current_catalog current_date \
    current_default_transform_group current_path current_role current_row current_schema current_time current_timestamp \
    current_transform_group_for_type current_user cursor cycle date day deallocate dec decimal decfloat declare default \
    define delete describe deterministic disconnect distinct double drop dynamic each else empty end end_frame \
    end_partition end-exec equals escape every except exec execute exists external false fetch filter float for foreign \
    frame_row free from full function fusion get global grant group grouping groups having hold hour identity in indicator \
    initial inner inout insensitive insert int integer intersect intersection interval into is join language large lateral \
    leading left like like_regex local localtime localtimestamp match match_number match_recognize matches member merge \
    method minute modifies module month multiset national natural nchar nclob new no none normalize not null numeric \
    octet_length occurrences_regex of offset old omit on one only open or order out outer over overlaps overlay parameter \
    partition pattern per percent period portion precedes precision prepare primary procedure ptf range reads real \
    recursive ref references referencing release result return returns revoke right rollback rollup row rows running \
    savepoint scope scroll search second seek select sensitive session_user set show similar skip smallint some specific \
    specifictype sql sqlexception sqlstate sqlwarning start static submultiset subset succeeds symmetric system \
    system_time system_user table tablesample then time timestamp timezone_hour timezone_minute to trailing translation \
    trigger true truncate uescape union unique unknown update user using value values varbinary varchar varying versioning \
    when whenever where window with within without year add asc collation desc final first last view",
    "true false unknown bigint binary blob boolean char character clob date dec decfloat decimal float int integer interval \
    nchar nclob national numeric real row smallint time timestamp varchar varying varbinary"];
const SCRIPT: [&str; 2] = ["as in of if for while finally var new function do return void else break catch instanceof with throw case default try \
    switch continue typeof delete let yield const class debugger async await static import from export extends using type \
    interface public private protected implements declare abstract readonly enum override satisfies setInterval setTimeout \
    clearInterval clearTimeout require exports eval isFinite isNaN parseFloat parseInt decodeURI decodeURIComponent \
    encodeURI encodeURIComponent escape unescape Object Function Boolean Symbol Math Date Number BigInt String RegExp \
    Array Float32Array Float64Array Int8Array Uint8Array Uint8ClampedArray Int16Array Int32Array Uint16Array Uint32Array \
    BigInt64Array BigUint64Array Set Map WeakSet WeakMap ArrayBuffer SharedArrayBuffer Atomics DataView JSON Promise \
    Generator GeneratorFunction AsyncFunction Reflect Proxy Intl WebAssembly Error EvalError InternalError RangeError \
    ReferenceError SyntaxError TypeError URIError any number boolean string object never symbol bigint unknown",
    "true false null undefined NaN Infinity arguments this super console window document localStorage sessionStorage module \
    self global"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Family { Words, Json, Keys, Diff, Markup, Css, Markdown }

struct Grammar {
    family: Family,
    words: [&'static str; 2],
    comment: &'static str,
    /// Words whose next name is a title.
    titles: &'static [&'static str],
    /// A name before a bracket is a title too.
    calls: bool,
}

const fn words(words: [&'static str; 2], comment: &'static str, titles: &'static [&'static str], calls: bool) -> Grammar {
    Grammar { family: Family::Words, words, comment, titles, calls }
}
const fn plain(family: Family, comment: &'static str) -> Grammar { Grammar { family, words: ["", "true false null yes no on off"], comment, titles: &[], calls: false } }

static RUST_GRAMMAR: Grammar = words(RUST, "//", &["fn", "struct", "enum", "trait", "union", "impl", "type", "mod", "macro"], true);
static SCRIPT_GRAMMAR: Grammar = words(SCRIPT, "//", &["function", "class", "extends", "new"], true);
static GO_GRAMMAR: Grammar = words(GO, "//", &["func"], false);
static PYTHON_GRAMMAR: Grammar = words(PYTHON, "#", &["def", "class"], false);
static BASH_GRAMMAR: Grammar = words(BASH, "#", &["function"], false);
static SQL_GRAMMAR: Grammar = words(SQL, "--", &[], false);
static JSON_GRAMMAR: Grammar = plain(Family::Json, "//");
static KEYS_GRAMMAR: Grammar = plain(Family::Keys, "#");
static DIFF_GRAMMAR: Grammar = plain(Family::Diff, "");
static MARKUP_GRAMMAR: Grammar = plain(Family::Markup, "");
static CSS_GRAMMAR: Grammar = plain(Family::Css, "");
static MARKDOWN_GRAMMAR: Grammar = plain(Family::Markdown, "");

fn grammar(language: &str) -> Option<&'static Grammar> {
    Some(match language {
        "rust" => &RUST_GRAMMAR,
        "typescript" | "javascript" | "ts" | "tsx" | "js" | "jsx" | "mts" | "cts" => &SCRIPT_GRAMMAR,
        "go" | "golang" => &GO_GRAMMAR,
        "python" | "py" => &PYTHON_GRAMMAR,
        "bash" | "sh" | "zsh" => &BASH_GRAMMAR,
        "sql" => &SQL_GRAMMAR,
        "json" => &JSON_GRAMMAR,
        "yaml" | "yml" | "toml" | "ini" => &KEYS_GRAMMAR,
        "diff" | "patch" => &DIFF_GRAMMAR,
        "xml" | "html" | "svg" => &MARKUP_GRAMMAR,
        "css" => &CSS_GRAMMAR,
        "markdown" | "md" => &MARKDOWN_GRAMMAR,
        _ => return None,
    })
}

/// Whether `language` has a grammar; a fence in any other reads "text".
pub fn known(language: &str) -> bool { grammar(language).is_some() }

/// The language of a file, by its extension.
pub fn for_path(path: &str) -> Option<&'static str> {
    let name = path.rsplit(['/', '\\']).next()?;
    let (stem, extension) = name.rsplit_once('.')?;
    if stem.is_empty() { return None; }
    Some(match extension.to_ascii_lowercase().as_str() {
        "go" => "go",
        "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" => "typescript",
        "sh" | "bash" | "zsh" => "bash",
        "json" | "jsonl" => "json",
        "py" => "python",
        "yaml" | "yml" => "yaml",
        "html" | "xml" | "svg" => "xml",
        "css" => "css",
        "md" => "markdown",
        "toml" | "ini" => "toml",
        "rs" => "rust",
        "sql" => "sql",
        "diff" | "patch" => "diff",
        _ => return None,
    })
}

/// The marked ranges of `code`, in order and apart.
pub fn marks(code: &str, language: &str) -> Box<[Mark]> {
    let Some(grammar) = grammar(language).filter(|_| code.len() <= LIMIT) else { return Box::default() };
    let mut scanner = Scanner { code, at: 0, marks: Vec::new(), grammar };
    match grammar.family {
        Family::Words | Family::Json => scanner.scan(),
        Family::Markup => scanner.markup(),
        _ => scanner.lines(),
    }
    scanner.marks.into()
}

struct Scanner<'a> {
    code: &'a str,
    at: usize,
    marks: Vec<Mark>,
    grammar: &'static Grammar,
}

fn letter(byte: u8) -> bool { byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80 }

fn listed(list: &str, word: &str) -> bool { list.split(' ').any(|entry| entry == word) }

impl Scanner<'_> {
    fn mark(&mut self, start: usize, end: usize, style: u8) {
        if start == end { return; }
        if let Some(last) = self.marks.last_mut().filter(|last| last.range.end as usize == start && last.style == style) {
            last.range.end = end as u32;
        } else {
            self.marks.push(Mark { range: start as u32..end as u32, style });
        }
    }

    fn rest(&self) -> &str { &self.code[self.at..] }

    fn line_end(&self) -> usize { self.rest().find('\n').map_or(self.code.len(), |at| self.at + at) }

    // The end of a string opened at `at` by `quote`: the closing quote, or the line's end for a quote that cannot span lines.
    fn string(&self, quote: &str, spans_lines: bool) -> usize {
        let body = self.at + quote.len();
        let mut escaped = false;
        for (at, char) in self.code[body..].char_indices() {
            if !escaped && self.code[body + at..].starts_with(quote) { return body + at + quote.len(); }
            if char == '\n' && !spans_lines { return body + at; }
            escaped = char == '\\' && !escaped;
        }
        self.code.len()
    }

    fn scan(&mut self) {
        let (python, bash, rust, script) = [&PYTHON_GRAMMAR, &BASH_GRAMMAR, &RUST_GRAMMAR, &SCRIPT_GRAMMAR].map(|other| std::ptr::eq(self.grammar, other)).into();
        let (go, sql) = (std::ptr::eq(self.grammar, &GO_GRAMMAR), std::ptr::eq(self.grammar, &SQL_GRAMMAR));
        let json = self.grammar.family == Family::Json;
        let bytes = self.code.as_bytes();
        // The word before, for names that follow a keyword.
        let mut previous = "";
        while self.at < bytes.len() {
            let start = self.at;
            let rest = &self.code[start..];
            let byte = bytes[start];
            let block = matches!((byte, bytes.get(start + 1)), (b'/', Some(b'*'))) && !python && !bash;
            if block || (rest.starts_with(self.grammar.comment) && (!bash || start == 0 || bytes[start - 1].is_ascii_whitespace())) {
                let end = if block { rest[2..].find("*/").map_or(bytes.len(), |at| start + at + 4) } else { self.line_end() };
                self.mark(start, end, QUIET | ITALIC);
                self.at = end;
                continue;
            }
            if (rust && (rest.starts_with("#[") || rest.starts_with("#!["))) || (python && byte == b'@' && self.code[..start].rsplit('\n').next().is_some_and(|line| line.trim().is_empty())) {
                let end = if rust { rest.find(']').map_or(bytes.len(), |at| start + at + 1) } else { self.line_end() };
                self.mark(start, end, QUIET);
                self.at = end;
                continue;
            }
            // A lifetime, unless a quote closes it.
            if rust && byte == b'\'' && bytes.get(start + 1).is_some_and(|byte| letter(*byte)) && bytes.get(start + 2) != Some(&b'\'') {
                let end = start + 1 + rest[1..].bytes().take_while(|byte| letter(*byte)).count();
                self.mark(start, end, QUIET);
                self.at = end;
                continue;
            }
            if matches!(byte, b'"' | b'\'' | b'`') && !(byte == b'\'' && json) {
                let triple = &rest[..rest.len().min(3)];
                let quote = if python && matches!(triple, "\"\"\"" | "'''") { triple } else { &rest[..1] };
                let end = self.string(quote, quote.len() == 3 || byte == b'`' || rust || bash || sql);
                self.mark(start, end, QUIET);
                self.at = end;
                previous = "";
                continue;
            }
            if bash && byte == b'$' {
                let name = rest[1..].bytes().take_while(|byte| letter(*byte)).count();
                let end = if rest[1..].starts_with('{') { rest.find('}').map_or(bytes.len(), |at| start + at + 1) } else { start + 1 + name };
                if end > start + 1 { self.mark(start, end, QUIET); }
                self.at = end;
                continue;
            }
            if byte.is_ascii_digit() || (json && byte == b'-') {
                let end = start + rest.bytes().enumerate().take_while(|(at, byte)| letter(*byte) || (*at == 0 && *byte == b'-')
                    || (*byte == b'.' && rest.as_bytes().get(at + 1).is_some_and(u8::is_ascii_digit))).count();
                // Shell words such as 2>&1 and v1.2 are not numbers there.
                if !bash { self.mark(start, end, QUIET); }
                self.at = end.max(start + 1);
                continue;
            }
            if !letter(byte) {
                self.at += rest.chars().next().map_or(1, char::len_utf8);
                if !byte.is_ascii_whitespace() { previous = ""; }
                continue;
            }
            let mut end = start + rest.bytes().take_while(|byte| letter(*byte) || (bash && *byte == b'-')).count();
            let mut word = &self.code[start..end];
            if rust && bytes.get(end) == Some(&b'!') && bytes.get(end + 1) != Some(&b'=') {
                end += 1;
                word = &self.code[start..end];
            }
            // A prefixed string: r"", b"", f"".
            if (rust || python) && word.len() <= 2 && matches!(bytes.get(end), Some(b'"' | b'\'')) && word.bytes().all(|byte| b"rbfuRBFU".contains(&byte)) {
                self.mark(start, end, QUIET);
                self.at = end;
                continue;
            }
            let field = start > 0 && bytes[start - 1] == b'.';
            let lower;
            let key = if sql { lower = word.to_ascii_lowercase(); lower.as_str() } else { word };
            let calls = matches!(bytes.get(end), Some(b'('));
            let style = if json {
                BOLD | QUIET
            } else if !field && listed(self.grammar.words[1], key) {
                QUIET
            } else if !field && listed(self.grammar.words[0], key) && !(bash && matches!(bytes.get(end), Some(b'=' | b'.' | b'/'))) && !(bash && start > 0 && matches!(bytes[start - 1], b'-' | b'/' | b'.')) {
                BOLD
            } else if self.grammar.titles.contains(&previous) && !(go && !calls) || (self.grammar.calls && calls && !word.ends_with('!')) || (rust && previous == "for" && !self.code[end..].trim_start().starts_with("in ")) {
                BOLD
            } else if rust && matches!(previous, "let" | "mut" | "for") {
                QUIET
            } else if script && bytes.get(end) == Some(&b':') && bytes.get(end + 1) != Some(&b':') {
                QUIET
            } else if script && byte.is_ascii_uppercase() && word.len() > 1 && !word.contains('_') && word.bytes().any(|byte| byte.is_ascii_lowercase()) {
                BOLD
            } else if script && word.len() > 1 && byte.is_ascii_uppercase() && !word.bytes().any(|byte| byte.is_ascii_lowercase()) {
                QUIET
            } else {
                0
            };
            if style != 0 { self.mark(start, end, style); }
            previous = word;
            self.at = end;
        }
    }

    fn lines(&mut self) {
        while self.at < self.code.len() {
            let (start, end) = (self.at, self.line_end());
            let line = &self.code[start..end];
            match self.grammar.family {
                Family::Diff => {
                    let style = if ["diff ", "index ", "--- ", "+++ ", "Index:", "====="].iter().any(|prefix| line.starts_with(prefix)) { QUIET | ITALIC }
                        else if line.starts_with("@@") { QUIET } else if line.starts_with('-') { DELETED } else { 0 };
                    if style != 0 { self.mark(start, end, style); }
                }
                Family::Markdown => {
                    if line.starts_with('#') { self.mark(start, end, BOLD); }
                    else if line.starts_with('>') { self.mark(start, end, QUIET | ITALIC); }
                }
                Family::Css => self.rule(start, line),
                _ => self.setting(start, line),
            }
            self.at = end + 1;
        }
    }

    // One line of TOML, INI or YAML.
    fn setting(&mut self, start: usize, line: &str) {
        let trimmed = line.trim_start();
        let mut at = start + line.len() - trimmed.len();
        if trimmed.starts_with(['#', ';']) { return self.mark(at, start + line.len(), QUIET | ITALIC); }
        if trimmed.starts_with('[') && trimmed.trim_end().ends_with(']') { return self.mark(at, start + line.trim_end().len(), BOLD); }
        let trimmed = trimmed.strip_prefix("- ").inspect(|_| at += 2).unwrap_or(trimmed);
        let key = trimmed.find(['=', ':']).filter(|at| trimmed.as_bytes()[*at] == b'=' || trimmed[at + 1..].is_empty() || trimmed[at + 1..].starts_with(' '));
        let mut value = at;
        if let Some(end) = key {
            let colon = usize::from(trimmed.as_bytes()[end] == b':');
            self.mark(at, at + trimmed[..end].trim_end().len() + colon, QUIET);
            value = at + end + 1;
        }
        // Every scalar is quiet: only brackets, commas and a comment's slant tell them apart.
        let rest = &self.code[value..start + line.len()];
        let comment = rest.find(" #").map_or(rest.len(), |at| at + 1);
        let scalar = rest[..comment].trim_end();
        let from = scalar.len() - scalar.trim_start().len();
        if !scalar.trim_start().starts_with(['[', '{']) { self.mark(value + from, value + scalar.len(), QUIET); }
        self.mark(value + comment, value + rest.len(), QUIET | ITALIC);
    }

    fn rule(&mut self, start: usize, line: &str) {
        let trimmed = line.trim_start();
        let at = start + line.len() - trimmed.len();
        if trimmed.starts_with("/*") { self.mark(at, start + line.len(), QUIET | ITALIC); }
        else if trimmed.starts_with('@') { self.mark(at, at + trimmed.find([' ', '{']).unwrap_or(trimmed.len()), BOLD); }
        else if let Some(colon) = trimmed.find(':').filter(|_| !trimmed.trim_end().ends_with('{')) { self.mark(at, at + colon, QUIET); }
        else if trimmed.starts_with(|char: char| char.is_ascii_alphabetic()) {
            self.mark(at, at + trimmed.find(|char: char| !char.is_ascii_alphanumeric()).unwrap_or(trimmed.len()), BOLD);
        }
    }

    fn markup(&mut self) {
        while let Some(open) = self.rest().find('<') {
            let start = self.at + open;
            let comment = self.code[start..].starts_with("<!--");
            let close = if comment { "-->" } else { ">" };
            let end = self.code[start..].find(close).map_or(self.code.len(), |at| start + at + close.len());
            self.mark(start, end, if comment { QUIET | ITALIC } else { BOLD });
            self.at = end;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(code: &str, language: &str) -> String {
        marks(code, language).iter().map(|mark| {
            let style = match mark.style { BOLD => "b", QUIET => "q", DELETED => "d", style if style & ITALIC != 0 => "i", _ => "x" };
            format!("{style}:{}", &code[mark.range.start as usize..mark.range.end as usize])
        }).collect::<Vec<_>>().join("|")
    }

    // Read off the web's highlighter for the same text.
    #[test]
    fn code_is_marked_like_the_web() {
        assert_eq!(read("let since = record.last_offset.load();", "rust"), "b:let|q:since|b:load");
        assert_eq!(read("pub fn f(x: &str) -> Result<u32, E> { println!(\"a{}\"); /* c */ None }", "rust"),
            "b:pub|b:fn|b:f|q:str|q:Result|q:u32|b:println!|q:\"a{}\"|i:/* c */|q:None");
        assert_eq!(read("impl Foo for Bar {}\nfor i in 0..n {}", "rust"), "b:impl|b:Foo|b:for|b:Bar|b:for|q:i|b:in|q:0");
        assert_eq!(read("cd /a && git commit -m \"x\" # c", "bash"), "b:cd|q:\"x\"|i:# c");
        assert_eq!(read("const f = (x: string) => g(x, 1) // c", "ts"), "b:const|q:x|b:string|b:g|q:1|i:// c");
        assert_eq!(read("def f(self):\n    return print(None)", "python"), "b:def|b:f|b:return|b:print|q:None");
        assert_eq!(read("[a.b]\nx = \"y\" # c", "toml"), "b:[a.b]|q:x|q:\"y\"|i:# c");
        assert_eq!(read("-old\n+new\n@@ -1 +1 @@", "diff"), "d:-old|q:@@ -1 +1 @@");
        assert_eq!(read("anything", "mermaid"), "");
        // Unclosed strings, lone quotes and multi-byte text never split a character.
        for language in ["rust", "ts", "python", "bash", "json", "sql", "yaml", "css", "html"] { marks("é\"é\\", language); marks("'é", language); }
    }
}
