// SPDX-License-Identifier: GPL-3.0-only
//! UEFI HII packages and IFRExtractor verbose dumps. Storage addresses are
//! relative to a VarStore in a form set, never to a flash device.

use std::collections::HashMap;
use std::fmt::Write;
use uuid::Uuid;

pub const MAX_INPUT: usize = 32 << 20;
const MAX_OPS: usize = 250_000;
const MAX_OUTPUT: usize = 64 << 20;
const INVALID: &str = "Invalid or truncated IFR";
type Result<T> = std::result::Result<T, String>;

#[derive(Default, Debug)]
pub struct Document {
    pub questions: Vec<Question>,
    pub instructions: Vec<String>,
    pub forms: usize,
    pub sets: usize,
    pub stores: usize,
}

#[derive(Debug, Default)]
pub struct Question {
    pub address: String,
    pub form: String,
    pub prompt: String,
    pub detail: String,
    pub choices: Vec<String>,
    pub start: usize,
    pub end: usize,
    pub opcode: u8,
}

impl Question {
    pub fn compact(&self) -> String {
        let mut s = format!(
            "{:<32} {}: {}",
            format!("{} ", self.address),
            self.form,
            self.prompt
        );
        if !self.choices.is_empty() {
            let _ = write!(s, " [{}]", self.choices.join(", "));
        }
        s
    }
}
impl Document {
    /// Sorted settings, including passwords, dates, times, ordered lists and actions.
    pub fn settings(&self) -> String {
        self.sorted(false)
    }
    /// The four question types supported by SlimIFR.
    pub fn slim(&self) -> String {
        self.sorted(true)
    }
    fn sorted(&self, slim: bool) -> String {
        let mut lines: Vec<_> = self
            .questions
            .iter()
            .filter(|q| !slim || matches!(q.opcode, 5..=7 | 0x1c))
            .map(Question::compact)
            .collect();
        lines.sort();
        lines.join("\n") + "\n"
    }
}

fn word(d: &[u8], p: usize) -> Result<u16> {
    let x = d.get(p..p + 2).ok_or(INVALID)?;
    Ok(u16::from_le_bytes([x[0], x[1]]))
}
fn number(d: &[u8], p: usize, len: usize) -> Result<u64> {
    let bytes = d.get(p..p + len).ok_or(INVALID)?;
    if len > 8 {
        return Err(INVALID.into());
    }
    let mut v = [0; 8];
    v[..len].copy_from_slice(bytes);
    Ok(u64::from_le_bytes(v))
}
fn guid(d: &[u8], p: usize) -> Result<String> {
    Ok(Uuid::from_bytes_le(d.get(p..p + 16).ok_or(INVALID)?.try_into().unwrap()).to_string())
}
fn cstr(bytes: &[u8]) -> Result<String> {
    let end = bytes.iter().position(|b| *b == 0).ok_or(INVALID)?;
    Ok(String::from_utf8_lossy(&bytes[..end]).into_owned())
}
fn name(code: u8) -> &'static str {
    const OPCODES: [&str; 101] = [
        "Reserved",
        "Form",
        "Subtitle",
        "Text",
        "Image",
        "OneOf",
        "CheckBox",
        "Numeric",
        "Password",
        "OneOfOption",
        "SuppressIf",
        "Locked",
        "Action",
        "ResetButton",
        "FormSet",
        "Ref",
        "NoSubmitIf",
        "InconsistentIf",
        "EqIdVal",
        "EqIdId",
        "EqIdValList",
        "And",
        "Or",
        "Not",
        "Rule",
        "GrayOutIf",
        "Date",
        "Time",
        "String",
        "Refresh",
        "DisableIf",
        "Animation",
        "ToLower",
        "ToUpper",
        "Map",
        "OrderedList",
        "VarStore",
        "VarStoreNameValue",
        "VarStoreEfi",
        "VarStoreDevice",
        "Version",
        "End",
        "Match",
        "Get",
        "Set",
        "Read",
        "Write",
        "Equal",
        "NotEqual",
        "GreaterThan",
        "GreaterEqual",
        "LessThan",
        "LessEqual",
        "BitwiseAnd",
        "BitwiseOr",
        "BitwiseNot",
        "ShiftLeft",
        "ShiftRight",
        "Add",
        "Subtract",
        "Multiply",
        "Divide",
        "Modulo",
        "RuleRef",
        "QuestionRef1",
        "QuestionRef2",
        "Uint8",
        "Uint16",
        "Uint32",
        "Uint64",
        "True",
        "False",
        "ToUint",
        "ToString",
        "ToBoolean",
        "Mid",
        "Find",
        "Token",
        "StringRef1",
        "StringRef2",
        "Conditional",
        "QuestionRef3",
        "Zero",
        "One",
        "Ones",
        "Undefined",
        "Length",
        "Dup",
        "This",
        "Span",
        "Value",
        "Default",
        "DefaultStore",
        "FormMap",
        "Catenate",
        "Guid",
        "Security",
        "ModalTag",
        "RefreshId",
        "WarningIf",
        "Match2",
    ];
    OPCODES.get(code as usize).copied().unwrap_or("Unknown")
}

mod strings;
use strings::strings;

fn quoted<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    let value = s.split_once(key)?.1.strip_prefix('"')?;
    let marker = match key {
        "Title: " if value.contains("\", Help:") => "\", Help:",
        "Prompt: " => "\", Help:",
        "Help: " => "\", QuestionFlags:",
        "Option: " => "\" Value:",
        _ => "\"",
    };
    value
        .rsplit_once(marker)
        .map(|(s, _)| s)
        .or_else(|| value.split('"').next())
}

struct Scope {
    code: u8,
    index: usize,
    question: Option<usize>,
    bit_fields: bool,
    expression_end: Option<usize>,
}

#[derive(Default)]
struct Parser {
    doc: Document,
    names: Vec<String>,
    stores: HashMap<u16, (String, String, bool)>,
    stack: Vec<Scope>,
    set: String,
    form: String,
    remaining: usize,
}

impl Parser {
    fn consume(&mut self, n: usize) -> Result<()> {
        self.remaining = self.remaining.checked_sub(n).ok_or("IFR output limit")?;
        Ok(())
    }

    fn op(&mut self, addr: usize, d: &[u8], verbose: &str) -> Result<()> {
        if d.len() < 2
            || d.len() != (d[1] & 127) as usize
            || self.stack.len() > 128
            || self.doc.instructions.len() >= MAX_OPS
        {
            return Err(format!("{INVALID} @ 0x{addr:X}"));
        }
        let code = d[0];
        let index = self.doc.instructions.len();
        let mut question = None;
        let title = |p: usize, key: &str| -> Result<String> {
            let id = word(d, p)? as usize;
            Ok(quoted(verbose, key)
                .map(str::to_owned)
                .or_else(|| self.names.get(id).cloned())
                .unwrap_or_else(|| format!("String #{id}"))
                .replace(['\n', '\r', '\0'], " "))
        };
        let mut description = String::new();
        if code == 0x29 {
            let open = self.stack.pop().ok_or("Unmatched IFR End")?;
            if let Some(q) = open.question {
                self.doc.questions[q].end = index + 1;
            }
            if open.code == 1 || open.code == 0x5d {
                self.form.clear();
            }
            if open.code == 14 {
                self.stores.clear();
                self.set.clear();
            }
        }
        // A conditional starts with a single expression opcode or with a
        // scoped expression. Its body can contain many sibling questions.
        if let Some(parent) = self.stack.last_mut()
            && parent.expression_end.is_none()
            && (code == 0x29 || (index == parent.index + 1 && d[1] & 128 == 0))
        {
            parent.expression_end = Some(index + 1);
        }
        let mut detail = String::new();
        match code {
            14 => {
                if d[1] & 128 == 0 || !self.stack.is_empty() {
                    return Err("Invalid FormSet scope".into());
                }
                self.doc.sets += 1;
                self.stores.clear();
                self.set = title(18, "Title: ")?;
                description = format!("{} · {} · {}", self.set, guid(d, 2)?, title(20, "Help: ")?);
            }
            1 | 0x5d => {
                self.doc.forms += 1;
                self.form = title(4, "Title: ")?;
                description = format!("0x{:04X} · {}", word(d, 2)?, self.form);
                if code == 0x5d {
                    for start in (4..d.len()).step_by(18) {
                        let _ = write!(
                            description,
                            " · {} {}",
                            title(start, "Title: ")?,
                            guid(d, start + 2)?
                        );
                    }
                }
            }
            0x24..=0x26 => {
                let id = word(d, if code == 0x24 { 18 } else { 2 })?;
                let guid = guid(d, if code == 0x24 { 2 } else { 4 })?;
                let (label, meta) = match code {
                    0x24 => (
                        cstr(d.get(22..).ok_or(INVALID)?)?,
                        format!("Size 0x{:X}", word(d, 20)?),
                    ),
                    0x26 if d.len() >= 27 => (
                        cstr(&d[26..])?,
                        format!(
                            "Size 0x{:X} · Attributes 0x{:X}",
                            word(d, 24)?,
                            number(d, 20, 4)?
                        ),
                    ),
                    _ => (format!("Store#{id}"), String::new()),
                };
                description = format!("0x{id:X} · {label} · {guid} · {meta}");
                self.stores.insert(
                    id,
                    (
                        label,
                        description.clone(),
                        code == 0x25 || (code == 0x26 && d.len() < 27),
                    ),
                );
                self.doc.stores += 1;
            }
            5..=8 | 0xc | 0xf | 0x1a..=0x1c | 0x23 => {
                let prompt = title(2, "Prompt: ")?;
                let help = title(4, "Help: ")?;
                let id = word(d, 6)?;
                let store = word(d, 8)?;
                let offset = word(d, 10)?;
                let flags = *d.get(12).ok_or(INVALID)?;
                let (label, meta, named) = self
                    .stores
                    .get(&store)
                    .cloned()
                    .unwrap_or_else(|| (format!("Store#{store}"), String::new(), false));
                let bits = matches!(code, 5..=7) && self.stack.iter().any(|sc| sc.bit_fields);
                let mut address = if code == 0xc {
                    format!("Action 0x{id:04X}")
                } else if named {
                    format!("{label}:{}", title(10, "VarName: ")?)
                } else if bits {
                    format!("{label}:0x{:04X}.{}", offset / 8, offset % 8)
                } else if store == 0 && !self.stores.contains_key(&0) {
                    format!("Question 0x{id:04X}")
                } else {
                    format!("{label}:0x{offset:04X}")
                };
                let mut choices = Vec::new();
                match code {
                    5 | 7 => {
                        let f = *d.get(13).ok_or(INVALID)?;
                        let width = if bits { 4 } else { 1usize << (f & 3) };
                        let bit_count = if bits { (f & 0x3f) as usize } else { width * 8 };
                        if bits && !(1..=32).contains(&bit_count) {
                            return Err(INVALID.into());
                        }
                        let min = number(d, 14, width)?;
                        let max = number(d, 14 + width, width)?;
                        let step = number(d, 14 + 2 * width, width)?;
                        if bits {
                            let _ = write!(address, "({bit_count} bit)");
                        } else if width != 1 {
                            let _ = write!(address, "(0x{width:02X})");
                        }
                        let digits = width * 2;
                        if code == 7 {
                            choices.push(format!("0x{min:0digits$X} - 0x{max:0digits$X}"));
                        }
                        detail = format!(
                            "{} bit · Min {min:#X} · Max {max:#X} · Step {step:#X} · Flags {f:#X}",
                            bit_count
                        );
                    }
                    6 => {
                        choices.push("0x00 / 0x01".into());
                        let f = *d.get(13).ok_or(INVALID)?;
                        detail = format!("Default {} · MfgDefault {}", f & 1 != 0, f & 2 != 0);
                    }
                    8 | 0x1c => {
                        let (lo, hi) = if code == 8 {
                            (word(d, 13)?, word(d, 15)?)
                        } else {
                            (
                                *d.get(13).ok_or(INVALID)? as u16,
                                *d.get(14).ok_or(INVALID)? as u16,
                            )
                        };
                        if lo == hi {
                            let _ = write!(address, "(0x{lo:02X})");
                        } else {
                            let _ = write!(address, "(0x{lo:02X}-0x{hi:02X})");
                        }
                        detail = format!("MinSize {lo} · MaxSize {hi}");
                    }
                    0xf if d.len() >= 15 => {
                        detail = format!("FormId 0x{:X}", word(d, 13)?);
                        if d.len() >= 17 {
                            let _ = write!(detail, " · QuestionId {:#X}", word(d, 15)?);
                        }
                        if d.len() >= 33 {
                            let _ = write!(detail, " · {}", guid(d, 17)?);
                        }
                        if d.len() >= 35 {
                            let _ = write!(detail, " · {}", title(33, "DevicePath: ")?);
                        }
                    }
                    0xc if d.len() >= 15 => detail = title(13, "QuestionConfig: ")?,
                    0x1a | 0x1b => detail = format!("Flags {:#X}", d.get(13).ok_or(INVALID)?),
                    0x23 => {
                        detail = format!(
                            "MaxContainers {} · Flags {:#X}",
                            d.get(13).ok_or(INVALID)?,
                            d.get(14).ok_or(INVALID)?
                        )
                    }
                    _ => {}
                }
                description = format!(
                    "{prompt} · QuestionId {id:#X} · VarStoreId {store:#X} · {address} · QuestionFlags {flags:#X} · {detail}"
                );
                if !help.is_empty() {
                    let _ = write!(description, "\n{help}");
                }
                if code != 0xf {
                    let mut info =
                        format!("{} / {}\n{}\n{}", self.set, self.form, meta, description);
                    for scope in &self.stack {
                        if matches!(scope.code, 0xa | 0x19 | 0x1e | 0x10 | 0x11 | 0x63) {
                            let end = scope.expression_end.unwrap_or(index);
                            for line in &self.doc.instructions[scope.index..end] {
                                if info.len() + line.len() > self.remaining {
                                    return Err("IFR output limit".into());
                                }
                                let _ = write!(info, "\n{}", line.trim());
                            }
                        }
                    }
                    self.consume(info.len() + address.len() + self.form.len() + prompt.len())?;
                    question = Some(self.doc.questions.len());
                    self.doc.questions.push(Question {
                        address,
                        form: if self.form.trim().is_empty() {
                            "(Empty)".into()
                        } else {
                            self.form.trim().into()
                        },
                        prompt: if prompt.is_empty() {
                            "(Empty)".into()
                        } else {
                            prompt.trim().into()
                        },
                        detail: info,
                        choices,
                        start: index,
                        end: index + 1,
                        opcode: code,
                    });
                }
            }
            9 | 0x5b => {
                let ty = *d.get(if code == 9 { 5 } else { 4 }).ok_or(INVALID)?;
                let p = if code == 9 { 6 } else { 5 };
                let value = match ty {
                    0..=3 => format!("0x{:02X}", number(d, p, 1 << ty)?),
                    4 => format!("0x{:02X}", number(d, p, 1)?),
                    5 => format!(
                        "{:02}:{:02}:{:02}",
                        number(d, p, 1)?,
                        number(d, p + 1, 1)?,
                        number(d, p + 2, 1)?
                    ),
                    6 => format!(
                        "{:04}-{:02}-{:02}",
                        word(d, p)?,
                        number(d, p + 2, 1)?,
                        number(d, p + 3, 1)?
                    ),
                    7 | 10 if d.len() >= p + 2 => title(p, "Value: ")?,
                    9 => "Undefined".into(),
                    12 if d.len() >= p + 22 => format!(
                        "QuestionId {:#X} · FormId {:#X} · {} · {}",
                        word(d, p)?,
                        word(d, p + 2)?,
                        guid(d, p + 4)?,
                        title(p + 20, "DevicePath: ")?
                    ),
                    8 => "Expression".into(),
                    _ => format!("{:02X?}", &d[p..]),
                };
                if code == 9 {
                    let label = title(2, "Option: ")?;
                    let text = format!("{value} - {label}");
                    self.consume(text.len())?;
                    description = text.clone();
                    if d[4] & 16 != 0 {
                        description.push_str(" · Default");
                    }
                    if d[4] & 32 != 0 {
                        description.push_str(" · MfgDefault");
                    }
                    if let Some(q) = self.stack.iter().rev().find_map(|s| s.question) {
                        self.doc.questions[q].choices.push(text);
                    }
                } else {
                    description = format!("DefaultId {:#X} · {value}", word(d, 2)?);
                }
            }
            2 | 3 | 0x0d => {
                description = format!("{} · {}", title(2, "Prompt: ")?, title(4, "Help: ")?);
                if code == 3 {
                    let _ = write!(description, " · {}", title(6, "Text: ")?);
                } else if code == 0x0d {
                    let _ = write!(description, " · DefaultId {:#X}", word(d, 6)?);
                } else if let Some(flags) = d.get(6) {
                    let _ = write!(description, " · Flags {flags:#X}");
                }
            }
            0x12 | 0x13 => {
                description = format!(
                    "Q{:#X} = {}{:#X}",
                    word(d, 2)?,
                    if code == 0x13 { "Q" } else { "" },
                    word(d, 4)?
                )
            }
            0x14 => {
                let count = word(d, 4)? as usize;
                let values = (0..count)
                    .map(|i| word(d, 6 + 2 * i).map(|v| format!("{v:#X}")))
                    .collect::<Result<Vec<_>>>()?;
                description = format!("Q{:#X} ∈ [{}]", word(d, 2)?, values.join(", "));
            }
            4 | 0x1f => description = format!("Id {:#X}", word(d, 2)?),
            0x18 | 0x3f => description = format!("RuleId {:#X}", d.get(2).ok_or(INVALID)?),
            0x1d => description = format!("{} s", d.get(2).ok_or(INVALID)?),
            0x27 => description = title(2, "DevicePath: ")?,
            0x49 | 0x4c | 0x59 => description = format!("{:#X}", d.get(2).ok_or(INVALID)?),
            0x4e => description = title(2, "String: ")?,
            0x51 if d.len() >= 4 => {
                description = title(2, "DevicePath: ")?;
                if d.len() >= 20 {
                    let _ = write!(description, " · {}", guid(d, 4)?);
                }
            }
            0x40 => description = format!("Q{:#X}", word(d, 2)?),
            0x42..=0x45 => description = format!("{:#X}", number(d, 2, 1 << (code - 0x42))?),
            0x5f | 0x60 | 0x62 | 0x64 => description = guid(d, 2)?,
            0x10 | 0x11 => description = title(2, "Error: ")?,
            0x63 => {
                description = format!(
                    "{} · {} s",
                    title(2, "Warning: ")?,
                    d.get(4).ok_or(INVALID)?
                )
            }
            0x5c => description = format!("{} · {:#X}", title(2, "Name: ")?, word(d, 4)?),
            0x2b | 0x2c => {
                description = format!(
                    "VarStoreId {:#X} · VarStoreInfo {:#X} · Type {:#X}",
                    word(d, 2)?,
                    word(d, 4)?,
                    d.get(6).ok_or(INVALID)?
                )
            }
            _ => {}
        }
        let indent = "  ".repeat(self.stack.len());
        let line = if verbose.is_empty() {
            format!(
                "{indent}0x{addr:06X}  {} {description}  {d:02X?}",
                name(code)
            )
        } else {
            format!("{indent}0x{addr:06X}  {verbose}  {d:02X?}")
        };
        self.consume(line.len())?;
        self.doc.instructions.push(line);
        if d[1] & 128 != 0 {
            self.stack.push(Scope {
                code,
                index,
                question,
                bit_fields: code == 0x5f && description == "82ddd68b-9163-4187-9b27-20a8fd60a71d",
                expression_end: None,
            });
        }
        Ok(())
    }
}

fn parse_verbose(s: &str, parser: &mut Parser) -> Result<()> {
    let mut pending = String::new();
    for part in s.lines() {
        let line = part.trim().trim_start_matches('\u{feff}');
        if pending.is_empty() {
            if !line.starts_with("0x") {
                continue;
            }
        } else {
            pending.push(' ');
        }
        pending.push_str(line);
        if pending.len() > 256 * 1024 {
            return Err("IFR line limit".into());
        }
        if !pending.ends_with('}') {
            continue;
        }
        let (offset, row) = pending.split_once(':').ok_or(INVALID)?;
        let addr = usize::from_str_radix(&offset[2..], 16).map_err(|_| INVALID)?;
        let Some((info, raw)) = row.strip_suffix('}').and_then(|s| s.rsplit_once('{')) else {
            continue;
        };
        // Multiline descriptions can contain both hex addresses and braced examples.
        if ["Help: \"", "Prompt: \"", "Option: \"", "Title: \""]
            .iter()
            .any(|key| info.rsplit_once(key).is_some_and(|(_, s)| !s.contains('"')))
        {
            continue;
        }
        if raw.len() > 512 {
            return Err(INVALID.into());
        }
        let data = raw
            .split_whitespace()
            .map(|v| u8::from_str_radix(v, 16).map_err(|_| INVALID))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        parser.op(addr, &data, info.trim())?;
        pending.clear();
    }
    if !pending.is_empty() {
        return Err("Missing IFRExtractor verbose byte dump".into());
    }
    Ok(())
}

fn forms(d: &[u8], offset: usize, p: &mut Parser) -> Result<()> {
    let mut i = 0;
    while i < d.len() {
        let n = (*d.get(i + 1).ok_or(INVALID)? & 127) as usize;
        p.op(i + offset, d.get(i..i + n).ok_or(INVALID)?, "")?;
        i += n;
    }
    if !p.stack.is_empty() {
        return Err("Unclosed IFR scope".into());
    }
    Ok(())
}

const LIST_END: [u8; 4] = [4, 0, 0, 0xdf];

fn list_length(d: &[u8]) -> Option<usize> {
    let len = number(d, 16, 4).ok()? as usize;
    (len >= 24 && d.get(..len)?.ends_with(&LIST_END)).then_some(len)
}

fn parse_lists(d: &[u8], p: &mut Parser) -> Result<()> {
    let mut base = 0;
    let mut count = 0;
    while base < d.len() {
        let end = base + list_length(&d[base..]).ok_or(INVALID)? - 4;
        let mut i = base + 20;
        let mut forms_packages = Vec::new();
        let mut language: Option<&[u8]> = None;
        while i < end {
            let n = number(d, i, 3)? as usize;
            if n < 4 || i + n > end {
                return Err(INVALID.into());
            }
            count += 1;
            if count > 4096 {
                return Err("HII package limit".into());
            }
            let pkg = &d[i..i + n];
            match pkg[3] {
                2 => forms_packages.push((i, pkg)),
                4 if n < 48 => return Err(INVALID.into()),
                4 if language.is_none() || pkg[46..48].eq_ignore_ascii_case(b"en") => {
                    language = Some(pkg);
                }
                0xdf => return Err(INVALID.into()),
                _ => {}
            }
            i += n;
        }
        if !forms_packages.is_empty() {
            p.names = language.map(strings).transpose()?.unwrap_or_default();
            for (addr, pkg) in forms_packages {
                forms(&pkg[4..], addr + 4, p)?;
            }
        }
        base = end + 4;
    }
    Ok(())
}

fn parse_packages(d: &[u8], p: &mut Parser) -> Result<()> {
    let mut i = 0;
    let mut packages = Vec::new();
    let mut count = 0;
    while i + 4 <= d.len() {
        if d[i..].starts_with(&LIST_END) {
            parse_group(&packages, p)?;
            packages.clear();
            i += 4;
            continue;
        }
        if i + 6 > d.len() {
            break;
        }
        if !matches!(d[i + 3], 2 | 4) {
            i += 1;
            continue;
        }
        let n = number(d, i, 3)? as usize;
        let Some(pkg) = d.get(i..i + n) else {
            i += 1;
            continue;
        };
        match d[i + 3] {
            2 if n >= 26
                && d[i + 4] == 14
                && d[i + 5] & 128 != 0
                && d[i + 5] & 127 >= 22
                && pkg.ends_with(&[0x29, 2]) => {}
            4 if n >= 48
                && number(pkg, 4, 4)? >= 47
                && number(pkg, 4, 4)? <= number(pkg, 8, 4)?
                && number(pkg, 8, 4)? < n as u64
                && pkg[46].is_ascii_alphabetic() => {}
            _ => {
                i += 1;
                continue;
            }
        }
        packages.push((i, pkg));
        i += n;
        count += 1;
        if count > 4096 {
            return Err("HII package limit".into());
        }
    }
    parse_group(&packages, p)
}

fn parse_group(packages: &[(usize, &[u8])], p: &mut Parser) -> Result<()> {
    // Standalone Setup sections can contain several groups of forms and
    // translations, in either order, without HII package list headers.
    let strings_first = packages.first().is_some_and(|(_, pkg)| pkg[3] == 4);
    p.names.clear();
    let mut preceding = &packages[..0];
    let mut groups = packages.chunk_by(|a, b| a.1[3] == b.1[3]);
    while let Some(group) = groups.next() {
        if group[0].1[3] == 4 {
            preceding = group;
            continue;
        }
        let translations = if strings_first {
            preceding
        } else {
            groups.next().unwrap_or_default()
        };
        if let Some((_, pkg)) = translations
            .iter()
            .find(|(_, pkg)| pkg[46..48].eq_ignore_ascii_case(b"en"))
            .or_else(|| translations.first())
        {
            p.names = strings(pkg)?;
        }
        for &(addr, body) in group {
            forms(&body[4..], addr + 4, p)?;
        }
    }
    Ok(())
}

pub fn parse(data: &[u8]) -> Result<Document> {
    if data.len() > MAX_INPUT {
        return Err("IFR input limit (32 MiB)".into());
    }
    let mut parser = Parser {
        remaining: MAX_OUTPUT,
        ..Parser::default()
    };
    if list_length(data).is_some() {
        parse_lists(data, &mut parser)?;
    } else if data.first() == Some(&14)
        && data.get(1).is_some_and(|n| n & 128 != 0)
        && !(data.get(3) == Some(&2)
            && data.get(4) == Some(&14)
            && number(data, 0, 3)? as usize <= data.len())
    {
        forms(data, 0, &mut parser)?;
    } else if let Ok(text) = std::str::from_utf8(data)
        && !text.contains('\0')
    {
        parse_verbose(text, &mut parser)?;
    } else if let Ok(packages) = crate::memory_rom::setup_packages(data) {
        parse_packages(&packages, &mut parser)?;
    } else {
        parse_packages(data, &mut parser)?;
    }
    if parser.doc.sets == 0 || !parser.stack.is_empty() {
        return Err(
            "Expected complete IFR form sets, HII packages or IFRExtractor verbose output".into(),
        );
    }
    Ok(parser.doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scoped_variables_and_choices() {
        let mut data = vec![14, 0x97];
        data.resize(23, 0);
        data.extend([0x24, 24]);
        data.extend([0; 16]);
        data.extend([1, 0, 0x80, 0, b'A', 0]);
        data.extend([
            1, 0x86, 2, 0, 1, 0, 0x19, 0x82, 0x46, 2, 5, 0x91, 2, 0, 3, 0, 1, 0, 1, 0, 4, 0, 0,
            0x10, 0, 3, 1, 9, 7, 4, 0, 16, 0, 3, 0x29, 2, 0x29, 2, 0x29, 2, 0x29, 2,
        ]);
        let doc = parse(&data).unwrap();
        assert_eq!(
            (doc.stores, doc.sets, doc.forms, doc.questions.len()),
            (1, 1, 1, 1)
        );
        let q = &doc.questions[0];
        assert_eq!(q.address, "A:0x0004");
        assert!(q.detail.contains("GrayOutIf"));
        assert_eq!(q.choices, ["0x03 - String #4"]);
        assert!(doc.instructions[q.start + 1].contains("Default"));
        for end in 0..data.len() {
            assert!(parse(&data[..end]).is_err());
        }
    }

    #[test]
    fn malformed() {
        for raw in [
            &[0x0e, 0x80][..],
            &[14, 0xff, 0],
            b"0x0000: FormSet { 0E 92 }",
            b"0x10: End { 29 02 }",
        ] {
            assert!(parse(raw).is_err());
        }
    }
    fn form_set() -> Vec<u8> {
        let mut data = vec![0x0e, 0x97];
        data.resize(23, 0);
        data.extend([1, 0x86, 0x01, 0, 1, 0]);
        data
    }

    #[test]
    fn extractor_labels_and_types() {
        let mut raw = form_set();
        raw.extend([6, 14, 2, 0, 3, 0, 1, 0, 1, 0, 5, 0, 0, 1]);
        raw.extend([0x1a, 14, 4, 0, 5, 0, 2, 0, 1, 0, 6, 0, 0, 0]);
        raw.extend([0x29, 2, 0x29, 2]);
        let mut verbose = String::from("Program version: 1.5.1\n");
        let mut i = 0;
        for desc in [
            r#"FormSet Title: "Setup", Help: "Help""#,
            r#"Form Title: "Boot""#,
            "CheckBox Prompt: \"Quiet Boot\", Help: \"Show {Unit}\n0x00: logo { 29 02 }\nnow\", QuestionFlags: 0",
            r#"Date Prompt: "Date", Help: "", QuestionFlags: 0"#,
            "End",
            "End",
        ] {
            let j = i + usize::from(raw[i + 1] & 127);
            let bytes = raw[i..j]
                .iter()
                .map(|x| format!("{x:02X}"))
                .collect::<Vec<_>>()
                .join(" ");
            writeln!(verbose, "0x{i:X}: {desc} {{ {bytes} }}").unwrap();
            i = j;
        }
        let doc = parse(verbose.as_bytes()).unwrap();
        let first = &doc.questions[0];
        assert_eq!(first.prompt, "Quiet Boot");
        assert!(first.detail.starts_with("Setup / Boot\n"));
        assert!(
            first
                .detail
                .contains("Show {Unit} 0x00: logo { 29 02 } now")
        );
        assert!(doc.slim().contains("Boot: Quiet Boot [0x00 / 0x01]"));
        assert_eq!(doc.settings().lines().count(), 2);
        assert_eq!(doc.slim().lines().count(), 1);
    }

    #[test]
    fn nested_conditions_do_not_include_prior_siblings() {
        let mut raw = form_set();
        raw.extend([0x0a, 0x82, 0x46, 0x82, 0x17, 2, 0x29, 2]);
        for i in [1, 2] {
            raw.extend([6, 14, 2, 0, 3, 0, i, 0, 1, 0, i, 0, 0, 0]);
        }
        raw.extend([0x29, 2, 0x29, 2, 0x29, 2]);
        let doc = parse(&raw).unwrap();
        let detail = &doc.questions[1].detail;
        assert!(detail.contains("SuppressIf") && detail.contains("True") && detail.contains("Not"));
        assert!(!detail.contains("QuestionId 0x1"));
    }

    #[test]
    fn bit_varstore_and_integer_bounds() {
        let mut raw = form_set();
        raw.extend([0x5f, 0x92]);
        raw.extend(
            Uuid::parse_str("82ddd68b-9163-4187-9b27-20a8fd60a71d")
                .unwrap()
                .to_bytes_le(),
        );
        raw.extend([7, 26, 0, 0, 0, 0, 1, 0, 1, 0, 9, 0, 0, 0x45]);
        for n in [0u32, 31, 1] {
            raw.extend(n.to_le_bytes());
        }
        raw.extend([0x29, 2, 7, 38, 0, 0, 0, 0, 2, 0, 1, 0, 8, 0, 0, 0x13]);
        for n in [0, u64::MAX, 1] {
            raw.extend(n.to_le_bytes());
        }
        raw.extend([0x29, 2, 0x29, 2]);
        let doc = parse(&raw).unwrap();
        assert_eq!(doc.questions[0].address, "Store#1:0x0001.1(5 bit)");
        assert!(doc.questions[0].detail.contains("Max 0x1F"));
        assert!(doc.slim().contains("0xFFFFFFFFFFFFFFFF"));
    }

    #[test]
    fn actions_are_searchable_settings_and_refs_are_navigation() {
        let mut raw = form_set();
        raw.extend([0xc, 13, 1, 0, 0, 0, 6, 16, 0, 0, 0, 0, 4]);
        raw.extend([0xf, 15, 1, 0, 0, 0, 7, 16, 0, 0, 0, 0, 0, 1, 0]);
        raw.extend([0x29, 2, 0x29, 2]);
        let doc = parse(&raw).unwrap();
        assert_eq!(doc.questions.len(), 1);
        assert!(doc.settings().starts_with("Action 0x1006"));
        assert!(!doc.slim().contains("Action"));
        assert!(doc.instructions[3].contains("Ref "));
    }

    #[test]
    fn package_lists_have_local_string_namespaces() {
        let mut raw = form_set();
        raw.extend([6, 14, 1, 0, 0, 0, 1, 0, 1, 0, 2, 0, 0, 0, 0x29, 2, 0x29, 2]);
        let mut form = vec![raw.len() as u8 + 4, 0, 0, 2];
        form.extend(raw);
        let strings = |lang: &[u8], c: u8| {
            let mut data = vec![58, 0, 0, 4, 52, 0, 0, 0, 52, 0, 0, 0];
            data.resize(46, 0);
            data.extend(lang);
            data.extend([0, 0x14, c, 0, 0, 0, 0]);
            data
        };
        let mut data = Vec::new();
        for packages in [
            vec![strings(b"en-US", b'A'), form.clone()],
            vec![form.clone(), strings(b"fr-FR", b'B')],
            vec![
                form.clone(),
                strings(b"fr-FR", b'D'),
                strings(b"EN-US", b'C'),
            ],
            vec![form],
        ] {
            let body = packages.concat();
            data.extend([0u8; 16]);
            data.extend((body.len() as u32 + 24).to_le_bytes());
            data.extend(body);
            data.extend([4, 0, 0, 0xdf]);
        }
        let doc = parse(&data).unwrap();
        let labels: Vec<_> = doc.questions.iter().map(|q| q.prompt.as_str()).collect();
        assert_eq!(labels, ["A", "B", "C", "String #1"]);
        data[20..23].fill(0);
        assert!(parse(&data).is_err());
    }

    #[test]
    fn independent_form_sets_in_hii_lists() {
        let mut bytes = Vec::new();
        for c in [b'A', b'B'] {
            let mut raw = form_set();
            raw.extend([6, 14, 1, 0, 0, 0, 1, 0, 1, 0, 2, 0, 0, 0, 0x29, 2, 0x29, 2]);
            bytes.extend([raw.len() as u8 + 4, 0, 0, 2]);
            bytes.extend(raw);
            let mut strings = vec![58, 0, 0, 4, 52, 0, 0, 0, 52, 0, 0, 0];
            strings.resize(46, 0);
            strings.extend(b"en-US\0");
            strings.extend([0x14, c, 0, 0, 0, 0]);
            bytes.extend(strings);
        }
        let doc = parse(&bytes).unwrap();
        assert_eq!((doc.sets, doc.forms, doc.questions.len()), (2, 2, 2));
        assert_eq!(doc.questions[0].prompt, "A");
        assert_eq!(doc.questions[1].form, "B");
    }
}
