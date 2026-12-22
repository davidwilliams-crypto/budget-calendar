//! The `.bgt` file format (loader `BudgetDB.loadFileData`, saver `BudgetDB.save`).
//! Reads plain, authenticated envelopes, Blowfish and legacy XOR files; saves plain or sealed.

use crate::crypto::{xor_line, LineCipher, HEADER_BLOWFISH, HEADER_XOR};
use crate::date::{is_leap, DATE_MAX};
use crate::javafmt::{java_double, parse_double, parse_int};
use crate::model::*;
use blake2::{Blake2s256, Digest};
use std::collections::{HashMap, HashSet};
use std::path::Path;

const EOD_PREFIX: &str = "## END-OF-DATA; line_no=";
const EOD_TRAILER: &str = " ##";
/// Upper bound for a loaded payment count (a daily schedule up to year 9999).
const MAX_N_PAYS: i32 = 4_000_000;
/// Enough for the maximum supported encrypted envelope, including its Base64 overhead.
pub const MAX_FILE_BYTES: usize = crate::sealed::MAX_ENVELOPE_BYTES;
const MAX_FILE_PAYMENTS: usize = 100_000;
const MAX_FIELDS: usize = 100_000;
const MAX_LOAD_LOG: usize = 64 * 1024;

/// Bound both the initial allocation and the actual stream. Metadata alone is
/// insufficient on a network share or when a sync client grows a file mid-read.
pub fn read_limited(path: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    use std::io::{Error, ErrorKind, Read};
    let too_large = || Error::new(ErrorKind::InvalidData, "This file exceeds the supported size limit.");
    let check = |meta: std::fs::Metadata| {
        if meta.is_dir() { return Err(Error::from(ErrorKind::IsADirectory)); }
        if !meta.is_file() { return Err(Error::new(ErrorKind::InvalidInput, "Choose a regular file.")); }
        if meta.len() > limit as u64 { return Err(too_large()); }
        Ok(())
    };
    check(std::fs::metadata(path)?)?;
    let file = std::fs::File::open(path)?;
    check(file.metadata()?)?;
    let mut bytes = Vec::new();
    file.take((limit as u64).saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() > limit { return Err(too_large()); }
    Ok(bytes)
}

pub fn read_file_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    read_limited(path, MAX_FILE_BYTES)
}

/// Deliberate deviation: clamp a loaded date to `0..=DATE_MAX` so the calendar arithmetic cannot
/// overflow.
fn clamp_date(v: i32, name: &str, log: &mut String, line_no: i32) -> i32 {
    let c = v.clamp(0, DATE_MAX);
    if c != v { log.push_str(&format!("({line_no}): {name} {v} out of range, using {c}\n")); }
    c
}

/// Result of parsing a file.
#[derive(Debug, Default)]
pub struct Loaded {
    pub payments: Vec<Payment>,
    /// Balance adjustments (`opt`) and day notes (`note`) from the `:` line.
    pub adjustments: Option<Payment>,
    pub notes: String,
    pub version: String,
    pub log: String,
    /// The file has data but no END-OF-DATA line. The app writes one on every save, so this file may
    /// have been cut short; files from older programs can lack it too, which is why this is reported
    /// rather than refused here. The caller must not open such a file silently.
    pub missing_end_marker: bool,
}

/// `str2unicodish` + legacy pass: `,` `\n` `\r` and every char >= 128 become `&#xhhhh;`.
/// Deliberate deviations (all decodable by the original): C0 controls other than tab (a NUL
/// would truncate an encrypted line), leading/trailing spaces and tabs (the loader trims every
/// token) and an `&` that starts an `&#x????;` window (it would be decoded on reload) are escaped
/// too, so every text field round-trips exactly.
pub fn encode_description(s: &str) -> String {
    let v: Vec<char> = s.chars().collect();
    let lead = v.iter().take_while(|c| **c == ' ' || **c == '\t').count();
    let trail = if lead == v.len() { 0 } else { v.iter().rev().take_while(|c| **c == ' ' || **c == '\t').count() };
    let mut out = String::with_capacity(s.len());
    for (i, &c) in v.iter().enumerate() {
        let edge = i < lead || i >= v.len() - trail;
        let entity = c == '&' && v.len() - i >= 8 && v[i + 1] == '#' && v[i + 2] == 'x' && v[i + 7] == ';';
        if (c as u32) > 0xFFFF {
            // Java works on UTF-16 units: write the surrogate pair
            let mut buf = [0u16; 2];
            for u in c.encode_utf16(&mut buf) { crate::push_hex_entity(&mut out, *u as u32, 4); }
        } else if (c as u32) >= 128 || c == ',' || ((c as u32) < 0x20 && c != '\t') || edge || entity {
            crate::push_hex_entity(&mut out, c as u32, 4);
        } else {
            out.push(c);
        }
    }
    out
}

/// `BufferedReader.readLine` terminators: `\r\n`, `\n` or a lone `\r`. Like `split('\n')`, the
/// final unterminated piece (empty after a trailing terminator) is yielded too.
pub(crate) fn logical_lines(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(text);
    std::iter::from_fn(move || {
        let s = rest?;
        match s.find(['\n', '\r']) {
            Some(i) => {
                let skip = if s[i..].starts_with("\r\n") { 2 } else { 1 };
                rest = Some(&s[i + skip..]);
                Some(&s[..i])
            }
            None => { rest = None; Some(s) }
        }
    })
}

/// Inverse of `encode_description`, also accepting the legacy U+00FF (`,`) / U+00FE (`\n`) bytes.
pub fn decode_description(s: &str) -> String {
    let v: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(v.len());
    let mut pending: Vec<u16> = Vec::new();
    fn flush(pending: &mut Vec<u16>, out: &mut String) {
        for r in char::decode_utf16(pending.drain(..)) { out.push(r.unwrap_or('?')); }
    }
    let mut i = 0;
    while i < v.len() {
        let c = v[i];
        if v.len() - i >= 8 && c == '&' && v[i + 1] == '#' && v[i + 2] == 'x' && v[i + 7] == ';' {
            let hex: String = v[i + 3..i + 7].iter().collect();
            match u16::from_str_radix(&hex, 16) {
                Ok(u) => pending.push(u),
                Err(_) => { flush(&mut pending, &mut out); out.push('?'); }
            }
            i += 8;
            continue;
        }
        flush(&mut pending, &mut out);
        if c == '\u{ff}' { out.push(','); }
        else if c == '\u{fe}' { out.push('\n'); }
        else { out.push(c); }
        i += 1;
    }
    flush(&mut pending, &mut out);
    out
}

/// Java `StringTokenizer(line, ",")`: empty tokens are skipped; every token is trimmed.
fn tokens(line: &str) -> Vec<&str> {
    // an all-blank token (the ` ` the saver puts before the options) is a token; only `,,` is skipped
    line.split(',').filter(|t| !t.is_empty()).map(str::trim).take(MAX_FIELDS + 1).collect()
}

/// Whether `date` (yyyymmdd, year 0 or later) is a day of the Gregorian calendar, leap days included.
fn is_real_day(date: i32) -> bool {
    let (y, m, d) = (date / 10000, date / 100 % 100, date % 100);
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if is_leap(y) { 29 } else { 28 },
        _ => return false,
    };
    (1..=days).contains(&d)
}

/// The legacy format updates notes, flags and colours by date, but amounts
/// intentionally preserve duplicates. Index each list while loading so a long
/// history, including one spread over several adjustment lines, stays linear.
#[derive(Default)]
struct OptionIndex {
    notes: HashMap<i32, usize>,
    flags: HashMap<i32, usize>,
    colours: HashMap<i32, usize>,
    fields: usize,
}

fn parse_options(p: &mut Payment, toks: &[&str], index: &mut OptionIndex) -> Result<(), String> {
    index.fields += toks.len();
    if index.fields > MAX_FIELDS { return Err("Too many dated options in one entry.".into()); }
    for &tok in toks {
        if tok.is_empty() { continue; }
        if let Some(rest) = tok.strip_prefix('$') {
            let rest = rest.trim();
            if !rest.is_empty() { p.category = Some(decode_description(rest)); }
            continue;
        }
        let n = tok.chars().count();
        if n < 8 { return Err(format!("invalid option: '{tok}'")); }
        // Exactly eight digits, no surrounding blanks: `parse_int` would accept "2026030 ".
        let head = tok.get(..8).filter(|h| h.bytes().all(|b| b.is_ascii_digit())).ok_or_else(|| format!("invalid option: '{tok}'"))?;
        let date = parse_int(head)?;
        // A date that is not a real day would be moved silently by the calendar; a negative or huge
        // one would overflow the calendar arithmetic (deliberate deviation).
        if !(0..=DATE_MAX).contains(&date) || !is_real_day(date) { return Err(format!("invalid option: '{tok}'")); }
        if n == 8 { p.add_no_transaction(date); continue; }
        let c = tok[8..].chars().next().unwrap();
        let rest = &tok[8 + c.len_utf8()..];
        match c {
            ';' | '#' | '^' => {
                let at = *index.flags.entry(date).or_insert_with(|| {
                    p.flag.push(PaymentFlag { date, value: c });
                    p.flag.len() - 1
                });
                p.flag[at].value = c;
            }
            '=' => {
                let note = rest.trim();
                if !note.is_empty() {
                    let at = *index.notes.entry(date).or_insert_with(|| {
                        p.note.push(Note { date, note: String::new() });
                        p.note.len() - 1
                    });
                    p.note[at].note = decode_description(note);
                }
            }
            ':' => p.add_custom_amount(date, parse_double(rest)?),
            '&' => {
                // -1 removes (as in the original); anything else is kept to 24-bit RGB so the
                // saved `{:x}` stays readable (a negative value would be written as 8 digits).
                let c = i32::from_str_radix(rest, 16).map_err(|e| e.to_string())?;
                if c == -1 {
                    // Compact once after the last line. A later re-add belongs at the end.
                    if let Some(at) = index.colours.remove(&date) { p.hilighting[at].bg_color = -1; }
                } else {
                    let at = *index.colours.entry(date).or_insert_with(|| {
                        p.hilighting.push(Hilight { date, bg_color: 0 });
                        p.hilighting.len() - 1
                    });
                    p.hilighting[at].bg_color = c & 0xFF_FFFF;
                }
            }
            _ => return Err(format!("Invalid option: '{tok}'")),
        }
    }
    Ok(())
}

/// Why a line did not parse: the field being read (named in the load log) and the error.
struct FieldError {
    field: &'static str,
    message: String,
}

/// `map_err` adapter naming the field an error belongs to.
fn in_field(field: &'static str) -> impl Fn(String) -> FieldError + Copy {
    move |message| FieldError { field, message }
}

/// The comma-separated fields of a payment line after the amount, read in order.
struct Fields<'a>(std::slice::Iter<'a, &'a str>);

impl<'a> Fields<'a> {
    fn text(&mut self, field: &'static str) -> Result<&'a str, FieldError> {
        self.0.next().copied().ok_or_else(|| FieldError { field, message: "NoSuchElementException".into() })
    }
    fn int(&mut self, field: &'static str) -> Result<i32, FieldError> {
        parse_int(self.text(field)?).map_err(in_field(field))
    }
}

/// Parse one payment line (everything after the first token has been checked not to be `:`, `=`, `v`).
fn parse_payment(mut first: &str, toks: &[&str], id: i32, today: i32, log: &mut String, line_no: i32) -> Result<Payment, FieldError> {
    let mut p = Payment::new(today);
    p.id = id;
    p.flag_value = FLAG_NONE;
    // Markers after the amount: the default transaction status, and `!` for a disabled payment.
    for (ch, status) in [('^', Some(FLAG_NONE)), (';', Some(FLAG_PAID)), ('#', Some(FLAG_IMPORTANT)), ('!', None)] {
        if let Some(i) = first.find(ch) {
            match status {
                Some(status) => p.flag_value = status,
                None => p.disabled = true,
            }
            first = &first[..i];
        }
    }
    if let Some(i) = first.find('%') {
        p.loan_amount = parse_double(&first[i + 1..]).map_err(in_field("loan amount"))?;
        first = &first[..i];
    }
    p.amount = parse_double(first).map_err(in_field("amount"))?;
    let mut fields = Fields(toks.iter());
    p.description = decode_description(fields.text("description")?);
    p.start_date = clamp_date(fields.int("start_date")?, "start_date", log, line_no);
    let in_frequency = in_field("frequency");
    let mut freq = fields.text("frequency")?.to_string();
    if let Some(i) = freq.find(';') {
        p.grace_period_days = parse_int(&freq[i + 1..]).map_err(in_frequency)?;
        freq.truncate(i);
    }
    let ft = freq.chars().last().ok_or_else(|| in_frequency("empty frequency".into()))?;
    p.frequency = parse_int(&freq[..freq.len() - ft.len_utf8()]).map_err(in_frequency)?;
    p.freq_type = ft;
    if !"dwmyWL".contains(ft) {
        return Err(in_frequency(format!("Invalid frequency type '{ft}'")));
    }
    // Deliberate deviation: clamp so corrupt files cannot hang or overflow the engine.
    if ft == 'W' { p.frequency = 1; }
    let freq_in = p.frequency;
    p.frequency = p.frequency.clamp(1, 100_000);
    if p.frequency != freq_in { log.push_str(&format!("({line_no}): frequency {freq_in} out of range, using {}\n", p.frequency)); }
    p.n_pays = fields.int("n_pays")?;
    let n_in = p.n_pays;
    // A negative count is corrupt: use the default of 1 (not 0, which could read as "indefinite").
    p.n_pays = if n_in < 0 { 1 } else { n_in.min(MAX_N_PAYS) };
    if p.n_pays != n_in { log.push_str(&format!("({line_no}): n_pays {n_in} out of range, using {}\n", p.n_pays)); }
    p.end_date = clamp_date(fields.int("end_date")?, "end_date", log, line_no);
    p.end_date = p.end_date.max(p.start_date);
    p.flags = fields.int("flags")?;
    if p.end_mode() == END_MODE_UNDEFINED {
        if p.n_pays == 0 && p.start_date == p.end_date { p.set_end_mode(END_MODE_INDEFINITE); }
        else if p.n_pays != 0 { p.set_end_mode(END_MODE_N_PAYS); }
        else { p.set_end_mode(END_MODE_DATE); }
    }
    p.image_path = Some(decode_description(fields.text("image_path")?));
    parse_options(&mut p, fields.0.as_slice(), &mut OptionIndex::default()).map_err(in_field("opts"))?;
    p.hilighting.retain(|h| h.bg_color != -1);
    Ok(p)
}

/// A UTF-8 byte-order mark (Notepad writes one): U+FEFF in decoded text, or the bytes EF BB BF as
/// `load_file` reads them (ISO-8859-1). It is not part of the first line.
pub(crate) fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').or_else(|| text.strip_prefix("\u{ef}\u{bb}\u{bf}")).unwrap_or(text)
}

/// `isEncrypted`: first line is one of the two encryption headers.
pub fn is_encrypted_text(text: &str) -> bool {
    let first = logical_lines(strip_bom(text)).next().unwrap_or("");
    first == HEADER_XOR || first == HEADER_BLOWFISH || first.starts_with(crate::sealed::HEADER)
}

/// `isDecryptable(path, password)`: the file parses with this password.
pub fn is_decryptable(text: &str, password: &str) -> bool {
    load_str(text, 20000101, Some(password)).is_ok()
}

enum Mode<'a> { Plain, Xor(&'a str), Blowfish(Box<LineCipher>) }

/// Parse the text of a `.bgt` file. `today` seeds new payments' default dates; `password` is used
/// only when the first line is an encryption header (a plain file ignores it, like the original).
pub fn load_str(text: &str, today: i32, password: Option<&str>) -> Result<Loaded, Box<Loaded>> {
    if text.len() > MAX_FILE_BYTES && text.chars().take(MAX_FILE_BYTES + 1).count() > MAX_FILE_BYTES {
        return Err(Box::new(Loaded { log: "This budget exceeds the supported size limit.".into(), ..Default::default() }));
    }
    let text = strip_bom(text);
    if logical_lines(text).any(|l| l.starts_with(crate::sealed::HEADER)) {
        let fail = |log: String| Box::new(Loaded { log, ..Default::default() });
        let password = password.ok_or_else(|| fail("Password required to unlock encrypted budget.".into()))?;
        let plain = crate::sealed::open(text, password).map_err(fail)?;
        // The authenticated payload is always an ordinary plain `.bgt`, never another cipher.
        if !plain.starts_with("v,2\n") { return Err(fail("Invalid encrypted budget payload.".into())); }
        return load_with(&plain, today, None, false);
    }
    let first = load_with(text, today, password, false);
    if first.is_err() {
        // Files saved by earlier builds with a 1-3 byte password used a zero-padded key.
        if let Some(p) = password.filter(|p| !p.is_empty() && p.len() < 4) {
            if logical_lines(text).next() == Some(HEADER_BLOWFISH) {
                if let ok @ Ok(_) = load_with(text, today, Some(p), true) { return ok; }
            }
        }
    }
    first
}

fn load_with(text: &str, today: i32, password: Option<&str>, legacy_key: bool) -> Result<Loaded, Box<Loaded>> {
    let mut r = Loaded { version: "1".into(), ..Default::default() };
    let mut adjustments = Payment::new(today);
    let mut index = OptionIndex::default();
    let mut errors = 0;
    let mut line_no = 0;
    let mut next_id = 1;
    let mut mode = Mode::Plain;
    let mut has_data = false;
    let mut ended = false;
    for raw_line in logical_lines(text) {
        line_no += 1;
        if ended {
            if !raw_line.trim().is_empty() && (!matches!(mode, Mode::Plain) || !raw_line.starts_with('#') || raw_line.starts_with(EOD_PREFIX)) {
                r.log.push_str("This file has extra data after its end marker. Open a complete backup instead.\n");
                errors += 1;
                break;
            }
            continue;
        }
        if r.log.len() > MAX_LOAD_LOG || errors >= 100 {
            r.log.push_str("Too many file errors. Check the format or restore a complete backup.\n");
            errors += 1;
            break;
        }
        if line_no == 1 {
            if raw_line == HEADER_XOR {
                mode = match password { Some(p) => Mode::Xor(p), None => Mode::Plain };
                continue;
            }
            if raw_line == HEADER_BLOWFISH {
                match password.map(|p| if legacy_key { LineCipher::new_legacy(p) } else { LineCipher::new(p) }) {
                    Some(Ok(c)) => { mode = Mode::Blowfish(Box::new(c)); continue; }
                    Some(Err(e)) => { r.log.push_str(&format!("unable to open file.\nException: {e}\nfailed")); return Err(Box::new(r)); }
                    None => { r.log.push_str("unable to open file.\nException: NullPointerException (no password)\nfailed"); return Err(Box::new(r)); }
                }
            }
        }
        let decoded;
        let line: &str = match &mode {
            Mode::Plain => raw_line,
            Mode::Xor(p) => { decoded = xor_line(raw_line, p); &decoded }
            Mode::Blowfish(c) => match c.decrypt_line(raw_line) {
                Ok(d) => { decoded = d; &decoded }
                Err(e) => { r.log.push_str(&format!("unable to open file.\nException: {e}\nfailed")); return Err(Box::new(r)); }
            },
        };
        if line.is_empty() || line.starts_with('#') {
            if let Some(rest) = line.strip_prefix(EOD_PREFIX) {
                ended = true;
                match rest.trim_end().strip_suffix(EOD_TRAILER).and_then(|n| n.parse::<i32>().ok()) {
                    Some(n) if n == line_no => continue,
                    Some(n) => {
                        r.log.push_str(&format!("mismatched number of read lines! line_no={line_no}, file_line_no={n}\n"));
                        errors += 1;
                        break;
                    }
                    None => {
                        let shown = &line[..line.floor_char_boundary(512)];
                        r.log.push_str(&format!("misformed end-of-data line: line_no={line_no}, text:'{shown}'\n"));
                        errors += 1;
                        break;
                    }
                }
            }
            continue;
        }
        let toks = tokens(line);
        if toks.len() > MAX_FIELDS {
            r.log.push_str(&format!("({line_no}): Too many options on a single line.\n"));
            errors += 1;
            break;
        }
        let Some(&first) = toks.first() else { continue };
        has_data = true;
        let res = match first {
            ":" => parse_options(&mut adjustments, &toks[1..], &mut index).map_err(in_field("opts")),
            "=" => { if let Some(t) = toks.get(1) { r.notes = decode_description(t); } Ok(()) }
            "v" => { if let Some(t) = toks.get(1) { r.version = decode_description(t); } Ok(()) }
            _ => {
                if r.payments.len() >= MAX_FILE_PAYMENTS {
                    r.log.push_str("This budget contains too many payments.\n");
                    errors += 1;
                    break;
                }
                let p = parse_payment(first, &toks[1..], next_id, today, &mut r.log, line_no);
                // the original increments the id right after the amount parses
                if !matches!(&p, Err(e) if e.field == "amount" || e.field == "loan amount") { next_id += 1; }
                p.map(|p| r.payments.push(p))
            }
        };
        if let Err(FieldError { field, mut message }) = res {
            if message.len() > 512 { message.truncate(message.floor_char_boundary(512)); message.push('…'); }
            r.log.push_str(&format!("({line_no}): Invalid data for '{field}'\nException: {message}\n"));
            errors += 1;
        }
    }
    adjustments.hilighting.retain(|h| h.bg_color != -1);
    r.adjustments = Some(adjustments);
    if errors != 0 {
        r.log.push_str("failed");
        return Err(Box::new(r));
    }
    // A budget always has its header lines, even with no payments: nothing at all is a damaged file.
    if !has_data {
        r.log = "This file is empty, so it holds no budget.".into();
        return Err(Box::new(r));
    }
    r.missing_end_marker = !ended;
    r.log.push_str(&format!("done.\n{} entries loaded.\n", r.payments.len()));
    Ok(r)
}

/// ISO-8859-1 bytes -> text.
pub fn latin1_decode(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}
/// Text -> ISO-8859-1 bytes (chars above 0xFF become `?`, like Java).
pub fn latin1_encode(s: &str) -> Vec<u8> {
    s.chars().map(|c| if (c as u32) < 256 { c as u8 } else { b'?' }).collect()
}

/// The text of a budget file. The format is ISO-8859-1 and the app writes plain ASCII with entities,
/// but Notepad saves an edited file as UTF-8, with or without a byte-order mark. Read as ISO-8859-1,
/// each accented letter would turn into two wrong ones and be saved that way. Accented ISO-8859-1 text, and the
/// legacy 0xFE and 0xFF bytes, are practically never valid UTF-8, so valid UTF-8 is taken as such.
/// An encrypted file without a mark keeps its bytes.
pub fn decode_text(bytes: &[u8]) -> String {
    if !bytes.is_ascii() {
        if let Ok(text) = std::str::from_utf8(bytes) {
            if text.starts_with('\u{feff}') || !is_encrypted_text(text) { return text.to_string(); }
        }
    }
    latin1_decode(bytes)
}

pub fn load_file(path: &Path, today: i32, password: Option<&str>) -> Result<Loaded, Box<Loaded>> {
    match read_file_bytes(path) {
        Ok(b) => load_str(&decode_text(&b), today, password),
        Err(e) => Err(Box::new(Loaded { log: format!("unable to open '{}' file.\nException: {e}\nfailed", path.display()), ..Default::default() })),
    }
}

/// `optsString(p)`.
pub fn opts_string(p: &Payment) -> String {
    let mut s = String::new();
    if let Some(c) = &p.category { s.push_str(", $"); s.push_str(&encode_description(c)); }
    for o in &p.opt {
        if o.deleted { s.push_str(&format!(", {:08}", o.date)); }
        else { s.push_str(&format!(", {:08}:{}", o.date, java_double(o.amount))); }
    }
    for f in &p.flag { s.push_str(&format!(", {:08}{}", f.date, f.value)); }
    for n in &p.note { s.push_str(&format!(", {:08}={}", n.date, encode_description(&n.note))); }
    for h in &p.hilighting { s.push_str(&format!(", {:08}&{:x}", h.date, (h.bg_color as u32) & 0xFF_FFFF)); }
    s
}

/// One payment line, exactly as the original writes it (no newline).
pub fn payment_line(p: &Payment) -> String {
    let loan = if p.end_mode() == END_MODE_LOAN_PAID || p.loan_amount != 0.0 { format!("%{}", java_double(p.loan_amount)) } else { String::new() };
    let dis = if p.disabled { "!" } else { "" };
    let fl = if p.flag_value != FLAG_NONE { p.flag_value.to_string() } else { String::new() };
    let grace = if p.grace_period_days != 0 { format!(";{}", p.grace_period_days) } else { String::new() };
    let img = p.image_path.as_deref().map(encode_description).unwrap_or_default();
    format!(
        "{}{loan}{dis}{fl}, {}, {}, {}{}{grace}, {}, {}, {}, {} {}",
        java_double(p.amount), encode_description(&p.description), p.start_date, p.frequency, p.freq_type,
        p.n_pays, p.end_date, p.flags, img, opts_string(p)
    )
}

/// The loader takes only finite amounts (`parse_double`), so a save refuses NaN and infinity before
/// anything is written, rather than producing a file that cannot be opened again.
fn check_finite(name: &str, p: &Payment) -> Result<(), String> {
    let finite = p.amount.is_finite() && p.loan_amount.is_finite() && p.opt.iter().all(|o| o.deleted || o.amount.is_finite());
    if finite { Ok(()) } else { Err(format!("Cannot save: '{name}' has an amount that is not a finite number")) }
}

/// Whole file text including the END-OF-DATA trailer (no final newline). Password saves encrypt
/// and authenticate the complete plain serialization with a fresh salt and nonce.
pub fn save_str(payments: &[Payment], adjustments: &Payment, notes: &str, password: Option<&str>) -> Result<String, String> {
    match password {
        Some(p) => {
            let plain = zeroize::Zeroizing::new(plain_str(payments, adjustments, notes)?);
            crate::sealed::seal(&plain, p)
        }
        None => plain_str(payments, adjustments, notes),
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn save_str_with_entropy(payments: &[Payment], adjustments: &Payment, notes: &str, password: &str, entropy: crate::sealed::HostEntropy) -> Result<String, String> {
    let plain = zeroize::Zeroizing::new(plain_str(payments, adjustments, notes)?);
    crate::sealed::seal_with_entropy(&plain, password, entropy.salt, entropy.nonce)
}

fn plain_str(payments: &[Payment], adjustments: &Payment, notes: &str) -> Result<String, String> {
    if payments.len() > MAX_FILE_PAYMENTS { return Err("This budget contains too many payments.".into()); }
    for p in payments.iter().chain(std::iter::once(adjustments)) {
        if p.opt.len() + p.note.len() + p.flag.len() + p.hilighting.len() + 10 > MAX_FIELDS {
            return Err("This entry contains too many dated options to save safely.".into());
        }
    }
    for p in payments { check_finite(&p.description, p)?; }
    check_finite("balance adjustments", adjustments)?;
    let mut out = String::new();
    let mut n = 0;
    let mut line = |s: String, out: &mut String| { n += 1; out.push_str(&s); out.push('\n'); };
    line("v,2".into(), &mut out);
    line(format!(":{}", opts_string(adjustments)), &mut out);
    line(format!("=,{}", encode_description(notes)), &mut out);
    for p in payments { line(payment_line(p), &mut out); }
    n += 1;
    out.push_str(&format!("{EOD_PREFIX}{n}{EOD_TRAILER}"));
    if out.len() > MAX_FILE_BYTES { return Err("This budget exceeds the supported file size limit.".into()); }
    Ok(out)
}

/// Plain wording for the common Windows failures (5 = access denied, 32 = sharing violation).
fn friendly_io_error(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(5) | Some(32) => "The file is read-only or open in another program.".to_string(),
        _ => e.to_string(),
    }
}

/// `path` with `suffix` appended to its native name. Appending to the path rather than its display
/// text keeps names that are not valid Unicode intact.
fn sibling(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    std::path::PathBuf::from(name)
}

fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Create a new, uniquely named file beside `path` to stage a replacement of it.
fn create_temp(path: &Path) -> std::io::Result<(std::path::PathBuf, std::fs::File)> {
    use std::fs;
    use std::io::ErrorKind;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    loop {
        let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let candidate = sibling(path, &format!(".tmp.{}.{id}", std::process::id()));
        match create_private(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists || fs::symlink_metadata(&candidate).is_ok() => continue,
            Err(error) => return Err(error),
        }
    }
}

/// The file a save replaces: for a symbolic link, the file it points to, so the rename updates that
/// file and keeps the link. A link that cannot be resolved is replaced as before.
fn save_target(path: &Path) -> std::borrow::Cow<'_, Path> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        if let Ok(real) = std::fs::canonicalize(path) { return real.into(); }
    }
    path.into()
}

/// Give a new file the permissions of the file it stands in for, so a save never lets more people
/// read a budget than before. Best effort: a file system without permissions keeps its defaults.
fn keep_permissions(file: &std::fs::File, original: Option<&std::fs::Metadata>) {
    #[cfg(unix)]
    if let Some(m) = original { let _ = file.set_permissions(m.permissions()); }
    #[cfg(not(unix))]
    let _ = (file, original);
}

/// Replace `path` with `bytes` through a synced temporary file in the same directory and a rename,
/// so the previous contents survive any failure before the rename. Nothing is left behind on failure.
pub(crate) fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;

    let path = &*save_target(path);
    let (temp_path, mut temp_file) = create_temp(path)?;
    keep_permissions(&temp_file, std::fs::metadata(path).ok().as_ref());
    let staged = temp_file.write_all(bytes).and_then(|()| temp_file.sync_all());
    drop(temp_file);
    let result = staged.and_then(|()| std::fs::rename(&temp_path, path));
    if result.is_err() { let _ = std::fs::remove_file(&temp_path); }
    result
}

const CHANGED_ON_DISK: &str = "The budget file changed on disk. Use Save as to keep your edits in a separate file, or reopen it to load the other changes.";

/// A new file must never replace another application's file between checking
/// for a free name and publishing the staged contents.
#[cfg(windows)]
fn publish_new(staged: &Path, path: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" { fn MoveFileW(from: *const u16, to: *const u16) -> i32; }
    fn wide(path: &Path) -> std::io::Result<Vec<u16>> {
        let mut text: Vec<u16> = path.as_os_str().encode_wide().collect();
        if text.contains(&0) { return Err(std::io::ErrorKind::InvalidInput.into()); }
        text.push(0);
        Ok(text)
    }
    let from = wide(staged)?;
    let to = wide(path)?;
    // SAFETY: both arguments are live NUL-terminated UTF-16 strings. MoveFileW
    // fails if the destination already exists and both paths share a directory.
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn publish_new(staged: &Path, path: &Path) -> std::io::Result<()> {
    std::fs::hard_link(staged, path)?;
    let _ = std::fs::remove_file(staged);
    Ok(())
}

fn existing_file(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match read_file_bytes(path) {
        Ok(old) => Ok(Some(old)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("File Save: cannot read original: {error}")),
    }
}

/// Skip byte-identical saves. Otherwise stage a complete file and retain the
/// previous version as a backup. Pruning only touches logged backup names.
pub fn save_file(path: &Path, content: &str) -> Result<(), String> {
    let original = existing_file(path)?;
    save_staged(path, content, original.as_deref())
}

/// The desktop records the bytes it opened or confirmed in Save as. None means
/// an unused destination. A deleted file can be recreated without overwriting.
pub fn save_if_unchanged(path: &Path, content: &str, expected: Option<&[u8]>) -> Result<(), String> {
    let original = existing_file(path)?;
    if original.is_some() && original.as_deref() != expected { return Err(CHANGED_ON_DISK.into()); }
    save_staged(path, content, original.as_deref())
}

fn save_staged(path: &Path, content: &str, original: Option<&[u8]>) -> Result<(), String> {
    save_staged_with(path, content, original, |from, to| std::fs::rename(from, to))
}

/// `replace` puts the finished file in place of the budget; tests stand in other kinds of drive.
fn save_staged_with(path: &Path, content: &str, original: Option<&[u8]>, replace: impl Fn(&Path, &Path) -> std::io::Result<()>) -> Result<(), String> {
    use std::fs;
    use std::io::{ErrorKind, Write};

    let path = &*save_target(path);
    if content.len() > MAX_FILE_BYTES && content.chars().take(MAX_FILE_BYTES + 1).count() > MAX_FILE_BYTES {
        return Err("File Save: budget exceeds the supported file size limit.".into());
    }
    let bytes = latin1_encode(content);
    if original == Some(bytes.as_slice()) { return Ok(()); }

    let (temp_path, mut temp_file) = create_temp(path).map_err(|error| format!("File Save: cannot create temporary file: {error}"))?;
    let original_meta = original.as_ref().and_then(|_| fs::metadata(path).ok());
    keep_permissions(&temp_file, original_meta.as_ref());

    let mut backup_path: Option<std::path::PathBuf> = None;
    let result = (|| -> Result<(), String> {
        temp_file.write_all(&bytes).map_err(|error| format!("File Save: {error}"))?;
        temp_file.flush().map_err(|error| format!("File Save: {error}"))?;
        temp_file.sync_all().map_err(|error| format!("File Save: {error}"))?;
        drop(temp_file);

        if let Some(old) = original {
            // Continue after the newest backup so index order is age order even after pruning.
            let mut index = match existing_backups(path).last() {
                Some((newest, _)) => newest.checked_add(1).ok_or("File Save: too many backup files")?,
                None => 0,
            };
            let mut backup = loop {
                let suffix = if index == 0 { ".bak".to_string() } else { format!(".bak.{index}") };
                let candidate = sibling(path, &suffix);
                match create_private(&candidate) {
                    Ok(file) => { backup_path = Some(candidate.clone()); break file }
                    // Windows may return AccessDenied for an existing directory.
                    Err(error) if error.kind() == ErrorKind::AlreadyExists || fs::symlink_metadata(&candidate).is_ok() => {
                        index = index.checked_add(1).ok_or("File Save: too many backup files")?;
                    }
                    Err(error) => return Err(format!("File Save: cannot create backup: {error}")),
                }
            };
            keep_permissions(&backup, original_meta.as_ref());
            backup.write_all(old).map_err(|error| format!("File Save: cannot write backup: {error}"))?;
            backup.flush().map_err(|error| format!("File Save: cannot flush backup: {error}"))?;
            backup.sync_all().map_err(|error| format!("File Save: cannot sync backup: {error}"))?;
        }

        if let Some(old) = original {
            // The backup itself can take time on a network share. Lock the current
            // file and compare the actual bytes again immediately before replacing it.
            use std::io::Read;
            let mut current = fs::File::open(path).map_err(|_| CHANGED_ON_DISK)?;
            // Some network and virtual drives have no locks at all: only a lock someone holds is a refusal.
            if let Err(fs::TryLockError::WouldBlock) = current.try_lock() {
                return Err("This file is in use. Try again, or use Save as to keep a separate copy.".into());
            }
            if current.metadata().map_err(|_| CHANGED_ON_DISK)?.len() != old.len() as u64 {
                return Err(CHANGED_ON_DISK.into());
            }
            let mut buffer = [0u8; 16 * 1024];
            for chunk in old.chunks(buffer.len()) {
                let part = &mut buffer[..chunk.len()];
                current.read_exact(part).map_err(|_| CHANGED_ON_DISK)?;
                if part != chunk { return Err(CHANGED_ON_DISK.into()); }
            }
            if current.read(&mut buffer[..1]).map_err(|_| CHANGED_ON_DISK)? != 0 { return Err(CHANGED_ON_DISK.into()); }
            // NTFS replaces a file that is still open here. FAT, exFAT and many network drives do not,
            // so there the file is let go first. A refused attempt changes nothing.
            replace(&temp_path, path).or_else(|_| { drop(current); replace(&temp_path, path) })
                .map_err(|error| format!("File Save: cannot replace original: {}", friendly_io_error(&error)))
        } else {
            publish_new(&temp_path, path).map_err(|error| {
                if error.kind() == ErrorKind::AlreadyExists { CHANGED_ON_DISK.into() }
                else { format!("File Save: cannot create budget: {}", friendly_io_error(&error)) }
            })
        }
    })();
    if result.is_err() {
        // Only this invocation's create_new temporary file and its own backup belong to us; the
        // original is untouched, so a backup of it would only pile up on every retry.
        let _ = fs::remove_file(&temp_path);
        if let Some(b) = &backup_path { let _ = fs::remove_file(b); }
    } else if let (Some(old), Some(name)) = (original, backup_path.as_deref().and_then(Path::file_name).and_then(|n| n.to_str())) {
        record_backup(path, name, old);
    }
    result
}

/// Backups kept beside a budget; older ones are removed after a successful save.
pub const MAX_BACKUPS: usize = 10;
/// For this many calendar days back, today included, the first backup of each day is kept beyond
/// `MAX_BACKUPS`. That backup is the budget as it stood before that day's saves, so a burst of quick
/// saves cannot push out the last good version.
pub const BACKUP_DAYS: usize = 30;

/// One backup of a budget, for listing.
#[derive(Clone, Debug, PartialEq)]
pub struct Backup {
    pub path: std::path::PathBuf,
    /// When the backup was written: the moment a save replaced that version.
    pub modified: Option<std::time::SystemTime>,
    pub size: u64,
}

/// The backups beside `path`, newest first. Only regular files are listed, whoever made them, and
/// listing changes nothing.
pub fn list_backups(path: &Path) -> Vec<Backup> {
    // A save through a symbolic link puts its backups beside the real file.
    let path = &*save_target(path);
    let mut found: Vec<(u64, Backup)> = existing_backups(path).into_iter().filter_map(|(index, path)| {
        let meta = std::fs::symlink_metadata(&path).ok().filter(|m| m.is_file())?;
        Some((index, Backup { path, modified: meta.modified().ok(), size: meta.len() }))
    }).collect();
    found.sort_by(|(a_index, a), (b_index, b)| (b.modified, b_index).cmp(&(a.modified, a_index)));
    found.into_iter().map(|(_, backup)| backup).collect()
}

/// `(index, path)` of every `.bak` (index 0) and `.bak.N` entry beside `path`, oldest first.
/// Entries of any kind count, and so does a file the app did not make: a new backup never takes
/// an index that is in use.
fn existing_backups(path: &Path) -> Vec<(u64, std::path::PathBuf)> {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else { return Vec::new() };
    let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut found: Vec<(u64, std::path::PathBuf)> = entries.flatten().filter_map(|entry| {
        let index = backup_index(name, entry.file_name().to_str()?)?;
        Some((index, entry.path()))
    }).collect();
    found.sort();
    found
}

/// The index of `file` when it is a backup of the budget file `budget`: `.bak` is 0, `.bak.N` is N.
fn backup_index(budget: &str, file: &str) -> Option<u64> {
    let rest = strip_file_name_prefix(file, &format!("{budget}.bak"))?;
    if rest.is_empty() { return Some(0); }
    let digits = rest.strip_prefix('.')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) { return None; }
    digits.parse().ok()
}

/// `name` without `prefix`, matched the way the file system matches names: ignoring case on
/// Windows, so `HOME.BGT.bak.3` is a backup of `Home.bgt` whichever spelling saved it.
fn strip_file_name_prefix<'a>(name: &'a str, prefix: &str) -> Option<&'a str> {
    if !cfg!(windows) { return name.strip_prefix(prefix); }
    let mut rest = name.chars();
    for p in prefix.chars() {
        if !rest.next()?.to_lowercase().eq(p.to_lowercase()) { return None; }
    }
    Some(rest.as_str())
}

/// Only the backup log is versioned. The budget and its backups stay byte-compatible.
fn backup_log_path(path: &Path) -> std::path::PathBuf {
    sibling(path, ".baklog")
}

struct LoggedBackup {
    name: String,
    digest: String,
}

/// Refuse malformed, duplicated, redirected or unrelated logs. The old
/// filename-only format cannot distinguish a hand-made replacement from a
/// backup. Keep those copies available for Restore and start tracking new ones.
fn logged_backups(path: &Path) -> Option<(Vec<LoggedBackup>, Option<Vec<u8>>)> {
    let log = backup_log_path(path);
    match std::fs::symlink_metadata(&log) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some((Vec::new(), None)),
        Ok(meta) if meta.is_file() => {}
        _ => return None,
    }
    let bytes = read_limited(&log, 256 * 1024).ok()?;
    let text = std::str::from_utf8(&bytes).ok()?;
    let budget = path.file_name()?.to_str()?;
    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    let mut version = None;
    for line in text.lines().filter(|line| !line.is_empty()) {
        let record = line.strip_prefix("v2\t").and_then(|line| line.split_once('\t'));
        let new_format = record.is_some();
        if *version.get_or_insert(new_format) != new_format { return None; }
        let name = record.map_or(line, |(_, name)| name);
        let index = backup_index(budget, name)?;
        if !seen.insert(index) { return None; }
        if let Some((digest, _)) = record {
            if digest.len() != 64 || !digest.bytes().all(|c| c.is_ascii_hexdigit()) { return None; }
            entries.push(LoggedBackup { name: name.into(), digest: digest.into() });
        }
    }
    version?;
    Some((entries, Some(bytes)))
}

/// Publish the inventory before deleting anything. A failed update leaves
/// extra copies on disk. Never replace an unrelated new file at this path.
fn update_backup_log(path: &Path, previous: Option<&[u8]>, text: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let (temp, mut file) = create_temp(path)?;
    let written = file.write_all(text).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| match previous {
        None => publish_new(&temp, path),
        Some(old) if is_regular_file(path) && read_limited(path, 256 * 1024)? == old => std::fs::rename(&temp, path),
        _ => Err(std::io::Error::other("Backup log changed on disk.")),
    });
    if result.is_err() { let _ = std::fs::remove_file(temp); }
    result
}

/// File names compare as the file system does: ignoring case on Windows.
fn same_name(a: &str, b: &str) -> bool {
    if cfg!(windows) { a.to_lowercase() == b.to_lowercase() } else { a == b }
}

fn is_regular_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

/// Seconds the local clock is ahead of UTC, now. Without a local clock, days are UTC days.
fn local_offset_seconds() -> i64 {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct SystemTime { y: u16, m: u16, dow: u16, d: u16, h: u16, mi: u16, s: u16, ms: u16 }
        extern "system" {
            fn GetLocalTime(t: *mut SystemTime);
            fn GetSystemTime(t: *mut SystemTime);
        }
        let mut local = SystemTime { y: 0, m: 0, dow: 0, d: 0, h: 0, mi: 0, s: 0, ms: 0 };
        let mut utc = SystemTime { y: 0, m: 0, dow: 0, d: 0, h: 0, mi: 0, s: 0, ms: 0 };
        unsafe { GetSystemTime(&mut utc); GetLocalTime(&mut local); }
        let minutes = |t: &SystemTime| t.h as i64 * 60 + t.mi as i64;
        // The two clocks differ by less than a day, so a different date is one day either way.
        let day = (local.y, local.m, local.d).cmp(&(utc.y, utc.m, utc.d)) as i64;
        (minutes(&local) - minutes(&utc) + day * 1440) * 60
    }
    #[cfg(not(windows))]
    { 0 }
}

/// The local calendar day of `time`, as a count of days since 1970.
fn local_day(time: std::time::SystemTime, offset: i64) -> Option<i64> {
    let seconds = time.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    Some((i64::try_from(seconds).ok()? + offset).div_euclid(86_400))
}

/// Keep both the latest saves and the first backup of each recent day.
fn backups_to_prune(days: &[Option<i64>], today: i64) -> Vec<usize> {
    let older = days.len().saturating_sub(MAX_BACKUPS);
    let mut first_of_day = HashSet::new();
    let mut prune = Vec::new();
    for (i, day) in days.iter().take(older).enumerate() {
        let Some(day) = *day else { continue };
        if today - day < BACKUP_DAYS as i64 && first_of_day.insert(day) { continue; }
        prune.push(i);
    }
    prune
}

fn backup_digest(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in Blake2s256::digest(bytes) {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn record_backup(path: &Path, backup: &str, original: &[u8]) {
    if backup.contains(['\n', '\r', '\t']) { return; }
    let Some((mut entries, previous)) = logged_backups(path) else { return };
    entries.retain(|entry| !same_name(&entry.name, backup) && is_regular_file(&path.with_file_name(&entry.name)));
    entries.push(LoggedBackup { name: backup.into(), digest: backup_digest(original) });
    let offset = local_offset_seconds();
    let days: Vec<_> = entries.iter().map(|entry| {
        std::fs::metadata(path.with_file_name(&entry.name)).and_then(|m| m.modified()).ok().and_then(|time| local_day(time, offset))
    }).collect();
    let prune: HashSet<_> = local_day(std::time::SystemTime::now(), offset)
        .map_or_else(Vec::new, |today| backups_to_prune(&days, today)).into_iter().collect();
    let mut log = String::new();
    let mut retiring = Vec::new();
    for (i, entry) in entries.into_iter().enumerate() {
        if prune.contains(&i) {
            retiring.push(entry);
        } else {
            log.push_str(&format!("v2\t{}\t{}\n", entry.digest, entry.name));
        }
    }
    if log.len() > 256 * 1024 || update_backup_log(&backup_log_path(path), previous.as_deref(), log.as_bytes()).is_err() { return; }

    // The log records the bytes we actually wrote. A file that has since been
    // edited, replaced or made unreadable becomes a manually managed backup.
    for entry in retiring {
        let candidate = path.with_file_name(entry.name);
        if !is_regular_file(&candidate) { continue; }
        let Ok(bytes) = read_file_bytes(&candidate) else { continue };
        if backup_digest(&bytes) == entry.digest {
            let _ = std::fs::remove_file(candidate);
        }
    }
}

#[cfg(test)]
mod tests {
    /// FAT, exFAT and many network drives refuse to replace a file that is open, even by the app itself.
    #[cfg(windows)]
    #[test]
    fn a_budget_saves_on_a_drive_that_cannot_replace_an_open_file() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("budget_simple_drive_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("budget.bgt");
        std::fs::write(&path, "old").unwrap();
        let simple = |from: &std::path::Path, to: &std::path::Path| {
            drop(std::fs::OpenOptions::new().read(true).share_mode(0).open(to)?);
            std::fs::rename(from, to)
        };
        super::save_staged_with(&path, "new", Some(b"old"), simple).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        // A budget another program holds is still refused, and nothing is left behind.
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
        assert!(super::save_staged_with(&path, "newer", Some(b"new"), simple).unwrap_err().contains("open in another program"));
        drop(held);
        let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|n| !n.ends_with(".baklog")).collect();
        names.sort();
        assert_eq!(names, ["budget.bgt", "budget.bgt.bak"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn non_bmp_text_roundtrips_and_java_surrogates_decode() {
        let s = "Pay \u{1F600} x, \u{e9}";
        let enc = super::encode_description(s);
        assert!(enc.contains("&#xd83d;&#xde00;"));
        assert_eq!(super::decode_description(&enc), s);
        assert_eq!(super::decode_description("&#xd83d;&#xde00;"), "\u{1F600}");
        assert_eq!(super::decode_description("a&#xd83d;b"), "a?b");
    }

    #[test]
    fn short_password_legacy_zero_padded_file_still_opens() {
        let text = "v,2\n:\n=,\n## END-OF-DATA; line_no=5 ##\n";
        let enc: Vec<String> = text.lines().map(|l| super::LineCipher::new_legacy("ab").unwrap().encrypt_line(l)).collect();
        let file = format!("{}\n{}\n", super::HEADER_BLOWFISH, enc.join("\n"));
        assert!(super::is_decryptable(&file, "ab"));
    }

    use super::*;
    #[test]
    fn corrupt_frequency_is_clamped_on_load() {
        for (f, n) in [(0, 5), (-1, 5), (i32::MAX, i32::MAX)] {
            let mut p = Payment::new(20240131);
            p.frequency = f;
            p.freq_type = 'm';
            p.n_pays = n;
            let adj = Payment::new(20240131);
            let text = save_str(&[p], &adj, "", None).unwrap();
            let l = load_str(&text, 20240131, None).unwrap_or_else(|l| panic!("{}", l.log));
            assert!((1..=100_000).contains(&l.payments[0].frequency));
            assert!((1..=MAX_N_PAYS).contains(&l.payments[0].n_pays));
        }
    }

    #[test]
    fn negative_n_pays_becomes_one_and_is_logged() {
        let text = "v,2\n:\n=,\n-10.0, A, 20260101, 1m, -5, 20260101, 0,  \n## END-OF-DATA; line_no=5 ##";
        let l = load_str(text, 20260101, None).unwrap_or_else(|l| panic!("{}", l.log));
        assert_eq!(l.payments[0].n_pays, 1);
        assert_ne!(l.payments[0].end_mode(), END_MODE_INDEFINITE);
        assert!(l.log.contains("n_pays -5"), "{}", l.log);
    }

    #[test]
    fn non_finite_amounts_are_rejected() {
        for amt in ["NaN", "Infinity", "-Infinity"] {
            let text = format!("v,2\n:\n=,\n{amt}, A, 20260101, 1m, 5, 20261201, 48,  \n## END-OF-DATA; line_no=5 ##");
            assert!(load_str(&text, 20260101, None).is_err(), "{amt}");
        }
        let text = "v,2\n:\n=,\n-10.0%Infinity, A, 20260101, 1m, 5, 20261201, 64,  \n## END-OF-DATA; line_no=5 ##";
        assert!(load_str(text, 20260101, None).is_err());
        let text = "v,2\n:\n=,\n-10.0, A, 20260101, 1m, 5, 20261201, 48,  , 20260301:NaN\n## END-OF-DATA; line_no=5 ##";
        assert!(load_str(text, 20260101, None).is_err());
    }

    #[test]
    fn option_date_before_year_1000_roundtrips() {
        let text = "v,2\n:\n=,\n-10.0, A, 20260101, 1m, 5, 20261201, 48,  , 00010101:5\n## END-OF-DATA; line_no=5 ##";
        let l = load_str(text, 20260101, None).unwrap_or_else(|l| panic!("{}", l.log));
        let adj = Payment::new(20260101);
        let saved = save_str(&l.payments, &adj, "", None).unwrap();
        assert!(saved.contains("00010101:5.0"), "{saved}");
        assert!(load_str(&saved, 20260101, None).is_ok());
    }

    #[test]
    fn local_day_follows_the_offset_and_the_first_of_each_recent_day_is_kept() {
        use std::time::{Duration, UNIX_EPOCH};
        let noon = UNIX_EPOCH + Duration::from_secs(100 * 86_400 + 43_200);
        assert_eq!(local_day(noon, 0), Some(100));
        assert_eq!(local_day(noon, 13 * 3600), Some(101));
        assert_eq!(local_day(noon, -13 * 3600), Some(99));
        // Twelve backups: three on day 90, nine today. Day 90's first and today's first stay.
        let days: Vec<Option<i64>> = [90, 90, 90].into_iter().chain([100; 9]).map(Some).collect();
        assert_eq!(backups_to_prune(&days, 100), [1]);
        // Unreadable file times are not safe to prune.
        let days: Vec<Option<i64>> = [None, Some(100 - BACKUP_DAYS as i64)].into_iter().chain([Some(100); 10]).collect();
        assert_eq!(backups_to_prune(&days, 100), [1]);
        // Protected backups can leave more than the limit: nothing unprotected is left to remove.
        let days: Vec<Option<i64>> = (0..15).map(|back| Some(100 - back)).rev().collect();
        assert!(backups_to_prune(&days, 100).is_empty());
        // Filling the allowance with daily backups used to delete the very
        // next save, even though it was the most recent version.
        let mut days = days;
        days.push(Some(100));
        assert!(backups_to_prune(&days, 100).is_empty());
        days.extend([Some(100); MAX_BACKUPS]);
        assert_eq!(backups_to_prune(&days, 100), [15]);
    }

    #[test]
    fn codec() {
        assert_eq!(encode_description("a,b\nc"), "a&#x002c;b&#x000a;c");
        assert_eq!(decode_description("a&#x002c;b&#x000a;c\u{ff}d"), "a,b\nc,d");
        assert_eq!(decode_description("&#xzzzz;"), "?");
    }

    #[test]
    fn encrypted_roundtrip() {
        let mut p = Payment::new(20240101);
        p.description = "Rent".into();
        p.amount = -1100.0;
        let adj = Payment::new(20240101);
        let text = save_str(&[p.clone()], &adj, "my notes", Some("pw")).unwrap();
        assert!(text.starts_with("#db*sealed\n"));
        assert!(is_encrypted_text(&text));
        assert!(!is_decryptable(&text, "wrong"));
        assert!(is_decryptable(&text, "pw"));
        let l = load_str(&text, 20240101, Some("pw")).unwrap_or_else(|l| panic!("{}", l.log));
        assert_eq!(l.notes, "my notes");
        assert_eq!(l.payments[0].description, "Rent");
        assert_eq!(l.payments[0].amount, -1100.0);
        assert!(load_str(&text, 20240101, None).is_err());
        // legacy XOR file reads back too
        // (a real legacy file counted its header in the trailer; drop the trailer, which is optional)
        let plain = save_str(&[p], &adj, "", None).unwrap();
        let plain = &plain[..plain.rfind('\n').unwrap()];
        let xored: String = plain.split('\n').map(|l| xor_line(l, "k")).collect::<Vec<_>>().join("\n");
        let legacy = format!("{HEADER_XOR}\n{xored}");
        let l = load_str(&legacy, 20240101, Some("k")).unwrap_or_else(|l| panic!("{}", l.log));
        assert_eq!(l.payments[0].description, "Rent");
    }
}
