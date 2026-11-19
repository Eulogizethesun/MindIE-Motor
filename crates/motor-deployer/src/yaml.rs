// Copyright (c) Huawei Technologies Co., Ltd. 2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! Order-preserving YAML value plus a PyYAML-compatible reader/emitter.
//!
//! The deployer reference (`examples/deployer/lib/utils.py`) loads the nine
//! Kubernetes templates with `yaml.safe_load_all` and writes them back with
//! `yaml.dump_all(..., allow_unicode=True, default_flow_style=False,
//! sort_keys=False, width=float("inf"))`. Customers diff these manifests in
//! `git`, so the Rust port must reproduce PyYAML's block layout exactly:
//! indentless block sequences, two-space indentation, insertion order, `0550`
//! parsed as octal, and PyYAML's scalar quoting rules.
//!
//! Only the YAML subset used by `examples/deployer/yaml_template/*.yaml` is
//! supported (block maps/sequences, flow collections, quoted/plain scalars,
//! comments and multi-document streams); anchors, tags, complex keys and block
//! scalars are rejected loudly instead of being silently misread.

use std::fmt;

/// An insertion-ordered YAML value mirroring PyYAML's `safe_load` types.
#[derive(Clone, Debug, PartialEq)]
pub enum YamlValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Seq(Vec<YamlValue>),
    Map(Vec<(String, YamlValue)>),
}

impl YamlValue {
    pub fn is_null(&self) -> bool {
        matches!(self, YamlValue::Null)
    }

    pub fn is_scalar(&self) -> bool {
        matches!(
            self,
            YamlValue::Null
                | YamlValue::Bool(_)
                | YamlValue::Int(_)
                | YamlValue::Float(_)
                | YamlValue::Str(_)
        )
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            YamlValue::Str(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            YamlValue::Int(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_seq(&self) -> Option<&Vec<YamlValue>> {
        match self {
            YamlValue::Seq(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_seq_mut(&mut self) -> Option<&mut Vec<YamlValue>> {
        match self {
            YamlValue::Seq(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_map(&self) -> Option<&Vec<(String, YamlValue)>> {
        match self {
            YamlValue::Map(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_map_mut(&mut self) -> Option<&mut Vec<(String, YamlValue)>> {
        match self {
            YamlValue::Map(items) => Some(items),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&YamlValue> {
        self.as_map().and_then(|items| {
            items
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value)
        })
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut YamlValue> {
        self.as_map_mut().and_then(|items| {
            items
                .iter_mut()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value)
        })
    }

    /// Python `mapping[key] = value`: replace in place, append otherwise.
    pub fn set(&mut self, key: &str, value: YamlValue) {
        if let YamlValue::Map(items) = self {
            if let Some((_, slot)) = items.iter_mut().find(|(name, _)| name == key) {
                *slot = value;
            } else {
                items.push((key.to_string(), value));
            }
        }
    }

    /// Python `mapping.pop(key, None)`.
    pub fn remove(&mut self, key: &str) -> Option<YamlValue> {
        match self {
            YamlValue::Map(items) => items
                .iter()
                .position(|(name, _)| name == key)
                .map(|index| items.remove(index).1),
            _ => None,
        }
    }

    /// Python `mapping.setdefault(key, {})` returning the child mapping.
    pub fn map_entry(&mut self, key: &str) -> &mut YamlValue {
        if self.get(key).is_none() {
            self.set(key, YamlValue::Map(Vec::new()));
        }
        self.get_mut(key).expect("inserted mapping entry")
    }

    /// Python `mapping.setdefault(key, [])` returning the child list.
    pub fn seq_entry_mut(&mut self, key: &str) -> Option<&mut Vec<YamlValue>> {
        if self.get(key).is_none() {
            self.set(key, YamlValue::Seq(Vec::new()));
        }
        self.get_mut(key).and_then(YamlValue::as_seq_mut)
    }

    /// Python `list.append`.
    pub fn push(&mut self, value: YamlValue) {
        if let YamlValue::Seq(items) = self {
            items.push(value);
        }
    }
}

/// A YAML read/write error carrying the 1-based source line when known.
#[derive(Debug, Clone, PartialEq)]
pub struct YamlError {
    pub message: String,
    pub line: usize,
}

impl YamlError {
    fn at(line: usize, message: impl Into<String>) -> Self {
        YamlError {
            message: message.into(),
            line,
        }
    }
}

impl fmt::Display for YamlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line > 0 {
            write!(formatter, "yaml line {}: {}", self.line, self.message)
        } else {
            write!(formatter, "yaml: {}", self.message)
        }
    }
}

impl std::error::Error for YamlError {}

#[derive(Clone, Debug)]
struct Line {
    indent: usize,
    text: String,
    number: usize,
}

/// Parse a single YAML document (PyYAML `safe_load`).
pub fn parse(text: &str) -> Result<YamlValue, YamlError> {
    let mut documents = parse_all(text)?;
    match documents.len() {
        0 => Ok(YamlValue::Null),
        1 => Ok(documents.remove(0)),
        count => Err(YamlError::at(
            0,
            format!("expected a single document, found {count}"),
        )),
    }
}

/// Parse a multi-document stream (PyYAML `safe_load_all`).
pub fn parse_all(text: &str) -> Result<Vec<YamlValue>, YamlError> {
    let mut documents = Vec::new();
    let mut current: Vec<Line> = Vec::new();
    for (offset, raw) in text.split('\n').enumerate() {
        let number = offset + 1;
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let stripped = strip_comment(raw);
        let trimmed = stripped.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "---" {
            if !current.is_empty() {
                documents.push(parse_lines(&current)?);
                current.clear();
            }
            continue;
        }
        if trimmed == "..." {
            if !current.is_empty() {
                documents.push(parse_lines(&current)?);
                current.clear();
            }
            continue;
        }
        if trimmed.starts_with('%') {
            return Err(YamlError::at(number, "directives are not supported"));
        }
        let indent = stripped.len() - stripped.trim_start().len();
        current.push(Line {
            indent,
            text: trimmed.to_string(),
            number,
        });
    }
    if !current.is_empty() {
        documents.push(parse_lines(&current)?);
    }
    Ok(documents)
}

fn parse_lines(lines: &[Line]) -> Result<YamlValue, YamlError> {
    let mut index = 0usize;
    let indent = lines[0].indent;
    let value = parse_block(lines, &mut index, indent)?;
    if index < lines.len() {
        return Err(YamlError::at(
            lines[index].number,
            "unexpected content after document root",
        ));
    }
    Ok(value)
}

fn parse_block(lines: &[Line], index: &mut usize, indent: usize) -> Result<YamlValue, YamlError> {
    if *index >= lines.len() {
        return Ok(YamlValue::Null);
    }
    if is_seq_item(&lines[*index].text) {
        parse_seq(lines, index, indent)
    } else {
        Ok(YamlValue::Map(parse_map(lines, index, indent)?))
    }
}

fn is_seq_item(text: &str) -> bool {
    text == "-" || text.starts_with("- ")
}

fn parse_map(
    lines: &[Line],
    index: &mut usize,
    indent: usize,
) -> Result<Vec<(String, YamlValue)>, YamlError> {
    let mut entries: Vec<(String, YamlValue)> = Vec::new();
    while *index < lines.len() && lines[*index].indent == indent {
        let line = lines[*index].clone();
        if is_seq_item(&line.text) {
            return Err(YamlError::at(
                line.number,
                "sequence item inside a mapping block",
            ));
        }
        let (raw_key, rest) = split_key(&line.text).ok_or_else(|| {
            YamlError::at(
                line.number,
                format!("expected 'key: value', found {:?}", line.text),
            )
        })?;
        let key = parse_key(&raw_key, line.number)?;
        *index += 1;
        let value = if rest.trim().is_empty() {
            parse_following_value(lines, index, indent)?
        } else {
            parse_inline_value(rest.trim(), line.number)?
        };
        set_entry(&mut entries, key, value);
    }
    Ok(entries)
}

fn parse_seq(lines: &[Line], index: &mut usize, indent: usize) -> Result<YamlValue, YamlError> {
    let mut items = Vec::new();
    while *index < lines.len() && lines[*index].indent == indent {
        let line = lines[*index].clone();
        if !is_seq_item(&line.text) {
            break;
        }
        let content = if line.text == "-" {
            ""
        } else {
            line.text[1..].trim_start()
        };
        *index += 1;
        if content.is_empty() {
            let item = if *index < lines.len() && lines[*index].indent > indent {
                let child_indent = lines[*index].indent;
                parse_block(lines, index, child_indent)?
            } else {
                YamlValue::Null
            };
            items.push(item);
            continue;
        }
        if is_seq_item(content) {
            let inner_indent = indent + 2;
            items.push(parse_seq_with_first(
                content,
                lines,
                index,
                inner_indent,
                line.number,
            )?);
            continue;
        }
        if let Some((raw_key, rest)) = split_key(content) {
            let key = parse_key(&raw_key, line.number)?;
            let mut entries: Vec<(String, YamlValue)> = Vec::new();
            let value = if rest.trim().is_empty() {
                parse_following_value(lines, index, indent + 2)?
            } else {
                parse_inline_value(rest.trim(), line.number)?
            };
            entries.push((key, value));
            while *index < lines.len() && lines[*index].indent == indent + 2 {
                let follow = lines[*index].clone();
                if is_seq_item(&follow.text) {
                    return Err(YamlError::at(
                        follow.number,
                        "sequence item inside an inline mapping",
                    ));
                }
                let (raw_key, rest) = split_key(&follow.text).ok_or_else(|| {
                    YamlError::at(
                        follow.number,
                        format!("expected 'key: value', found {:?}", follow.text),
                    )
                })?;
                let key = parse_key(&raw_key, follow.number)?;
                *index += 1;
                let value = if rest.trim().is_empty() {
                    parse_following_value(lines, index, indent + 2)?
                } else {
                    parse_inline_value(rest.trim(), follow.number)?
                };
                set_entry(&mut entries, key, value);
            }
            items.push(YamlValue::Map(entries));
            continue;
        }
        items.push(parse_inline_value(content, line.number)?);
    }
    Ok(YamlValue::Seq(items))
}

/// Parse a nested sequence whose first `- item` already appeared inline.
fn parse_seq_with_first(
    content: &str,
    lines: &[Line],
    index: &mut usize,
    inner_indent: usize,
    number: usize,
) -> Result<YamlValue, YamlError> {
    let mut items = Vec::new();
    let rest = if content == "-" {
        ""
    } else {
        content[1..].trim_start()
    };
    if rest.is_empty() {
        let item = if *index < lines.len() && lines[*index].indent > inner_indent {
            let child_indent = lines[*index].indent;
            parse_block(lines, index, child_indent)?
        } else {
            YamlValue::Null
        };
        items.push(item);
    } else if is_seq_item(rest) {
        items.push(parse_seq_with_first(
            rest,
            lines,
            index,
            inner_indent + 2,
            number,
        )?);
    } else {
        items.push(parse_inline_value(rest, number)?);
        while *index < lines.len() && lines[*index].indent == inner_indent {
            let follow = lines[*index].clone();
            if !is_seq_item(&follow.text) {
                break;
            }
            let content = if follow.text == "-" {
                ""
            } else {
                follow.text[1..].trim_start()
            };
            *index += 1;
            if content.is_empty() {
                let item = if *index < lines.len() && lines[*index].indent > inner_indent {
                    let child_indent = lines[*index].indent;
                    parse_block(lines, index, child_indent)?
                } else {
                    YamlValue::Null
                };
                items.push(item);
            } else {
                items.push(parse_inline_value(content, follow.number)?);
            }
        }
        return Ok(YamlValue::Seq(items));
    }
    while *index < lines.len()
        && lines[*index].indent == inner_indent
        && is_seq_item(&lines[*index].text)
    {
        let follow = lines[*index].clone();
        let content = if follow.text == "-" {
            ""
        } else {
            follow.text[1..].trim_start()
        };
        *index += 1;
        if content.is_empty() {
            let item = if *index < lines.len() && lines[*index].indent > inner_indent {
                let child_indent = lines[*index].indent;
                parse_block(lines, index, child_indent)?
            } else {
                YamlValue::Null
            };
            items.push(item);
        } else {
            items.push(parse_inline_value(content, follow.number)?);
        }
    }
    Ok(YamlValue::Seq(items))
}

fn set_entry(entries: &mut Vec<(String, YamlValue)>, key: String, value: YamlValue) {
    if let Some((_, slot)) = entries.iter_mut().find(|(name, _)| name == &key) {
        *slot = value;
    } else {
        entries.push((key, value));
    }
}

/// Parse the block that follows `key:` (or an inline map entry with no value).
///
/// An empty value is either a nested block (`indent > parent`), an indentless
/// block sequence that starts at the *same* column as the key (PyYAML's
/// `rules:\n- ...` form), or null.
fn parse_following_value(
    lines: &[Line],
    index: &mut usize,
    indent: usize,
) -> Result<YamlValue, YamlError> {
    if *index >= lines.len() {
        return Ok(YamlValue::Null);
    }
    let next = &lines[*index];
    if next.indent > indent {
        let child_indent = next.indent;
        return parse_block(lines, index, child_indent);
    }
    if next.indent == indent && is_seq_item(&next.text) {
        return parse_seq(lines, index, indent);
    }
    Ok(YamlValue::Null)
}

fn parse_key(raw: &str, number: usize) -> Result<String, YamlError> {
    let value = parse_inline_value(raw.trim(), number)?;
    match value {
        YamlValue::Str(text) => Ok(text),
        YamlValue::Int(number_value) => Ok(number_value.to_string()),
        YamlValue::Bool(flag) => Ok(flag.to_string()),
        YamlValue::Null => Ok(String::new()),
        _ => Err(YamlError::at(number, "mapping keys must be scalars")),
    }
}

/// Split `key: value` at the first top-level colon followed by space/EOL.
fn split_key(text: &str) -> Option<(String, String)> {
    let mut quote: Option<char> = None;
    let mut depth = 0usize;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if let Some(active) = quote {
            if ch == active {
                if active == '\'' && chars.peek().map(|(_, next)| *next) == Some('\'') {
                    chars.next();
                } else {
                    quote = None;
                }
            } else if active == '"' && ch == '\\' {
                chars.next();
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '[' | '{' => depth += 1,
            ']' | '}' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => {
                let rest = &text[index + 1..];
                if rest.is_empty() || rest.starts_with(' ') {
                    return Some((text[..index].trim().to_string(), rest.to_string()));
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_inline_value(text: &str, number: usize) -> Result<YamlValue, YamlError> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(YamlValue::Null);
    }
    let first = text.chars().next().expect("non-empty");
    if first == '[' || first == '{' {
        let mut flow = FlowParser {
            chars: text.chars().collect(),
            position: 0,
            number,
        };
        let value = flow.parse_value()?;
        flow.skip_spaces();
        if flow.position != flow.chars.len() {
            return Err(YamlError::at(
                number,
                "trailing content after flow collection",
            ));
        }
        return Ok(value);
    }
    if first == '\'' || first == '"' {
        let mut flow = FlowParser {
            chars: text.chars().collect(),
            position: 0,
            number,
        };
        let value = flow.parse_quoted()?;
        flow.skip_spaces();
        if flow.position != flow.chars.len() {
            return Err(YamlError::at(
                number,
                "trailing content after quoted scalar",
            ));
        }
        return Ok(value);
    }
    if first == '&' || first == '*' || first == '!' {
        return Err(YamlError::at(
            number,
            "anchors, aliases and tags are not supported",
        ));
    }
    if first == '|' || first == '>' {
        return Err(YamlError::at(number, "block scalars are not supported"));
    }
    Ok(resolve_plain(text))
}

struct FlowParser {
    chars: Vec<char>,
    position: usize,
    number: usize,
}

impl FlowParser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.position).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek();
        if ch.is_some() {
            self.position += 1;
        }
        ch
    }

    fn skip_spaces(&mut self) {
        while matches!(self.peek(), Some(' ') | Some('\t')) {
            self.position += 1;
        }
    }

    fn parse_value(&mut self) -> Result<YamlValue, YamlError> {
        self.skip_spaces();
        match self.peek() {
            Some('[') => self.parse_seq(),
            Some('{') => self.parse_map(),
            Some('\'') | Some('"') => self.parse_quoted(),
            Some(_) => Ok(resolve_plain(&self.parse_plain_until(&[',', ']', '}']))),
            None => Ok(YamlValue::Null),
        }
    }

    fn parse_seq(&mut self) -> Result<YamlValue, YamlError> {
        self.bump();
        let mut items = Vec::new();
        loop {
            self.skip_spaces();
            match self.peek() {
                Some(']') => {
                    self.bump();
                    return Ok(YamlValue::Seq(items));
                }
                None => return Err(YamlError::at(self.number, "unterminated flow sequence")),
                _ => {}
            }
            items.push(self.parse_value()?);
            self.skip_spaces();
            match self.peek() {
                Some(',') => {
                    self.bump();
                }
                Some(']') => {
                    self.bump();
                    return Ok(YamlValue::Seq(items));
                }
                _ => {
                    return Err(YamlError::at(
                        self.number,
                        "expected ',' or ']' in flow sequence",
                    ))
                }
            }
        }
    }

    fn parse_map(&mut self) -> Result<YamlValue, YamlError> {
        self.bump();
        let mut entries: Vec<(String, YamlValue)> = Vec::new();
        loop {
            self.skip_spaces();
            match self.peek() {
                Some('}') => {
                    self.bump();
                    return Ok(YamlValue::Map(entries));
                }
                None => return Err(YamlError::at(self.number, "unterminated flow mapping")),
                _ => {}
            }
            let key = if matches!(self.peek(), Some('\'') | Some('"')) {
                match self.parse_quoted()? {
                    YamlValue::Str(text) => text,
                    other => format!("{other:?}"),
                }
            } else {
                self.parse_plain_until(&[':'])
            };
            self.skip_spaces();
            if self.peek() != Some(':') {
                return Err(YamlError::at(self.number, "expected ':' in flow mapping"));
            }
            self.bump();
            let value = self.parse_value()?;
            set_entry(&mut entries, key.trim().to_string(), value);
            self.skip_spaces();
            match self.peek() {
                Some(',') => {
                    self.bump();
                }
                Some('}') => {
                    self.bump();
                    return Ok(YamlValue::Map(entries));
                }
                _ => {
                    return Err(YamlError::at(
                        self.number,
                        "expected ',' or '}' in flow mapping",
                    ))
                }
            }
        }
    }

    fn parse_plain_until(&mut self, stops: &[char]) -> String {
        let mut text = String::new();
        while let Some(ch) = self.peek() {
            if stops.contains(&ch) {
                break;
            }
            text.push(ch);
            self.position += 1;
        }
        text.trim().to_string()
    }

    fn parse_quoted(&mut self) -> Result<YamlValue, YamlError> {
        let quote = self.bump().expect("quote");
        let mut text = String::new();
        loop {
            let ch = match self.bump() {
                Some(ch) => ch,
                None => return Err(YamlError::at(self.number, "unterminated quoted scalar")),
            };
            if ch == quote {
                if quote == '\'' && self.peek() == Some('\'') {
                    self.bump();
                    text.push('\'');
                    continue;
                }
                return Ok(YamlValue::Str(text));
            }
            if quote == '"' && ch == '\\' {
                let escape = self
                    .bump()
                    .ok_or_else(|| YamlError::at(self.number, "unterminated escape"))?;
                let decoded = match escape {
                    '0' => '\0',
                    'a' => '\u{7}',
                    'b' => '\u{8}',
                    't' => '\t',
                    'n' => '\n',
                    'v' => '\u{b}',
                    'f' => '\u{c}',
                    'r' => '\r',
                    'e' => '\u{1b}',
                    ' ' => ' ',
                    '"' => '"',
                    '/' => '/',
                    '\\' => '\\',
                    'N' => '\u{85}',
                    '_' => '\u{a0}',
                    'L' => '\u{2028}',
                    'P' => '\u{2029}',
                    'x' | 'u' | 'U' => {
                        let width = match escape {
                            'x' => 2,
                            'u' => 4,
                            _ => 8,
                        };
                        let mut digits = String::new();
                        for _ in 0..width {
                            digits.push(
                                self.bump().ok_or_else(|| {
                                    YamlError::at(self.number, "truncated escape")
                                })?,
                            );
                        }
                        let code = u32::from_str_radix(&digits, 16)
                            .map_err(|_| YamlError::at(self.number, "invalid unicode escape"))?;
                        char::from_u32(code)
                            .ok_or_else(|| YamlError::at(self.number, "invalid unicode scalar"))?
                    }
                    other => {
                        return Err(YamlError::at(
                            self.number,
                            format!("unsupported escape \\{other}"),
                        ))
                    }
                };
                text.push(decoded);
            } else {
                text.push(ch);
            }
        }
    }
}

/// Strip a `#` comment that starts the line or follows whitespace (quote-aware).
fn strip_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut previous = '\0';
    let mut chars = line.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if let Some(active) = quote {
            if ch == active {
                if active == '\'' && chars.peek().map(|(_, next)| *next) == Some('\'') {
                    chars.next();
                } else {
                    quote = None;
                }
            } else if active == '"' && ch == '\\' {
                chars.next();
            }
            previous = ch;
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '#' if previous == '\0' || previous == ' ' || previous == '\t' => {
                return &line[..index]
            }
            _ => {}
        }
        previous = ch;
    }
    line
}

// ---------------------------------------------------------------------------
// Implicit typing (PyYAML 1.1 resolver subset)
// ---------------------------------------------------------------------------

fn resolve_plain(text: &str) -> YamlValue {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => return YamlValue::Null,
        _ => {}
    }
    if matches!(
        text,
        "true" | "True" | "TRUE" | "yes" | "Yes" | "YES" | "on" | "On" | "ON"
    ) {
        return YamlValue::Bool(true);
    }
    if matches!(
        text,
        "false" | "False" | "FALSE" | "no" | "No" | "NO" | "off" | "Off" | "OFF"
    ) {
        return YamlValue::Bool(false);
    }
    if let Some(number) = parse_int(text) {
        return YamlValue::Int(number);
    }
    if let Some(number) = parse_float(text) {
        return YamlValue::Float(number);
    }
    YamlValue::Str(text.to_string())
}

fn parse_int(text: &str) -> Option<i64> {
    let (sign, body) = match text.strip_prefix('-') {
        Some(rest) => (-1i64, rest),
        None => (1i64, text.strip_prefix('+').unwrap_or(text)),
    };
    if body.is_empty() {
        return None;
    }
    let digits = body.replace('_', "");
    let parsed = if let Some(hex) = digits.strip_prefix("0x") {
        i64::from_str_radix(hex, 16).ok()?
    } else if let Some(binary) = digits.strip_prefix("0b") {
        i64::from_str_radix(binary, 2).ok()?
    } else if digits.len() > 1 && digits.starts_with('0') {
        if !digits.chars().all(|ch| ('0'..='7').contains(&ch)) {
            return None;
        }
        i64::from_str_radix(&digits[1..], 8).ok()?
    } else if digits == "0"
        || (digits.starts_with(|ch: char| ch.is_ascii_digit()) && !digits.starts_with('0'))
    {
        digits.parse::<i64>().ok()?
    } else {
        return None;
    };
    Some(sign * parsed)
}

fn parse_float(text: &str) -> Option<f64> {
    let (sign, body) = match text.strip_prefix('-') {
        Some(rest) => (-1.0f64, rest),
        None => (1.0f64, text.strip_prefix('+').unwrap_or(text)),
    };
    let lower = body.to_ascii_lowercase();
    if lower == ".inf" {
        return Some(sign * f64::INFINITY);
    }
    if lower == ".nan" {
        return Some(f64::NAN);
    }
    if !body.contains('.') {
        // PyYAML's float resolver requires a decimal point (`1e+3` stays a string).
        return None;
    }
    let (mantissa, exponent) = match body.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => {
            if !exponent.starts_with('+') && !exponent.starts_with('-') {
                return None;
            }
            if exponent[1..].is_empty() || !exponent[1..].chars().all(|ch| ch.is_ascii_digit()) {
                return None;
            }
            (mantissa, Some(exponent))
        }
        None => (body, None),
    };
    let (whole, fraction) = mantissa.split_once('.')?;
    if !whole.chars().all(|ch| ch.is_ascii_digit() || ch == '_') {
        return None;
    }
    if !fraction.chars().all(|ch| ch.is_ascii_digit() || ch == '_') {
        return None;
    }
    let mut normalized = mantissa.replace('_', "");
    if normalized.starts_with('.') {
        normalized.insert(0, '0');
    }
    if normalized.ends_with('.') {
        normalized.push('0');
    }
    if let Some(exponent) = exponent {
        normalized.push('e');
        normalized.push_str(exponent);
    }
    normalized.parse::<f64>().ok().map(|value| sign * value)
}

// ---------------------------------------------------------------------------
// PyYAML-compatible emitter
// ---------------------------------------------------------------------------

/// Emit one document using PyYAML `yaml.dump` defaults.
pub fn dump(value: &YamlValue) -> String {
    let mut out = String::new();
    emit_document(value, &mut out);
    out
}

/// Emit a multi-document stream using PyYAML `yaml.dump_all` defaults.
pub fn dump_all(documents: &[YamlValue]) -> String {
    let mut out = String::new();
    for (index, document) in documents.iter().enumerate() {
        if index > 0 {
            out.push_str("---\n");
        }
        emit_document(document, &mut out);
    }
    out
}

fn emit_document(value: &YamlValue, out: &mut String) {
    match value {
        YamlValue::Map(items) if items.is_empty() => out.push_str("{}\n"),
        YamlValue::Seq(items) if items.is_empty() => out.push_str("[]\n"),
        YamlValue::Map(items) => emit_map(items, 0, out),
        YamlValue::Seq(items) => emit_seq(items, 0, out, false),
        scalar => {
            out.push_str(&emit_scalar_block(scalar, 0));
            out.push_str("\n...\n");
        }
    }
}

fn emit_map(items: &[(String, YamlValue)], indent: usize, out: &mut String) {
    for (key, value) in items {
        push_indent(indent, out);
        emit_map_entry(key, value, indent, out);
    }
}

fn emit_map_entry(key: &str, value: &YamlValue, key_indent: usize, out: &mut String) {
    out.push_str(&emit_key(key));
    out.push(':');
    match value {
        scalar if scalar.is_scalar() => {
            out.push(' ');
            out.push_str(&emit_scalar_block(scalar, key_indent + 2));
            out.push('\n');
        }
        YamlValue::Seq(items) if items.is_empty() => out.push_str(" []\n"),
        YamlValue::Map(items) if items.is_empty() => out.push_str(" {}\n"),
        YamlValue::Seq(items) => {
            out.push('\n');
            emit_seq(items, key_indent, out, false);
        }
        YamlValue::Map(items) => {
            out.push('\n');
            emit_map(items, key_indent + 2, out);
        }
        _ => unreachable!("all YAML values are covered"),
    }
}

fn emit_seq(items: &[YamlValue], dash_indent: usize, out: &mut String, first_inline: bool) {
    for (index, item) in items.iter().enumerate() {
        if !(index == 0 && first_inline) {
            push_indent(dash_indent, out);
        }
        out.push('-');
        match item {
            scalar if scalar.is_scalar() => {
                out.push(' ');
                out.push_str(&emit_scalar_block(scalar, dash_indent + 2));
                out.push('\n');
            }
            YamlValue::Map(entries) if entries.is_empty() => out.push_str(" {}\n"),
            YamlValue::Seq(entries) if entries.is_empty() => out.push_str(" []\n"),
            YamlValue::Map(entries) => {
                out.push(' ');
                emit_map_entry(&entries[0].0, &entries[0].1, dash_indent + 2, out);
                for (key, value) in &entries[1..] {
                    push_indent(dash_indent + 2, out);
                    emit_map_entry(key, value, dash_indent + 2, out);
                }
            }
            YamlValue::Seq(entries) => {
                out.push(' ');
                emit_seq(entries, dash_indent + 2, out, true);
            }
            _ => unreachable!("all YAML values are covered"),
        }
    }
}

fn push_indent(indent: usize, out: &mut String) {
    for _ in 0..indent {
        out.push(' ');
    }
}

fn emit_key(key: &str) -> String {
    emit_string(key)
}

fn emit_scalar(value: &YamlValue) -> String {
    match value {
        YamlValue::Null => "null".to_string(),
        YamlValue::Bool(true) => "true".to_string(),
        YamlValue::Bool(false) => "false".to_string(),
        YamlValue::Int(number) => number.to_string(),
        YamlValue::Float(number) => emit_float(*number),
        YamlValue::Str(text) => emit_string(text),
        _ => unreachable!("collections are not scalars"),
    }
}

/// Emit a scalar in block context. Multi-line strings follow PyYAML's
/// single-quoted style (one blank continuation line per source break) unless a
/// leading/trailing space around a break forces double quotes.
fn emit_scalar_block(value: &YamlValue, indent: usize) -> String {
    match value {
        YamlValue::Str(text) if text.contains('\n') => {
            if single_quote_safe_multiline(text) {
                single_quote_multiline(text, indent)
            } else {
                double_quote(text)
            }
        }
        other => emit_scalar(other),
    }
}

/// PyYAML allows single-quoted style for a multi-line scalar unless a line
/// after a break starts with a space, or a line before a break ends with one
/// (or it contains a non-printable character other than `\n`).
fn single_quote_safe_multiline(text: &str) -> bool {
    if text
        .chars()
        .any(|ch| ch != '\n' && is_double_quote_char(ch))
    {
        return false;
    }
    let segments: Vec<&str> = text.split('\n').collect();
    for (index, segment) in segments.iter().enumerate() {
        if index > 0 && segment.starts_with(' ') {
            return false;
        }
        if index + 1 < segments.len() && segment.ends_with(' ') {
            return false;
        }
    }
    true
}

fn single_quote_multiline(text: &str, indent: usize) -> String {
    let mut out = String::from("'");
    let characters: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < characters.len() {
        if characters[index] == '\n' {
            let mut breaks = 0;
            while index < characters.len() && characters[index] == '\n' {
                breaks += 1;
                index += 1;
            }
            for _ in 0..=breaks {
                out.push('\n');
            }
            for _ in 0..indent {
                out.push(' ');
            }
            continue;
        }
        if characters[index] == '\'' {
            out.push('\'');
        }
        out.push(characters[index]);
        index += 1;
    }
    out.push('\'');
    out
}

fn emit_float(number: f64) -> String {
    if number.is_nan() {
        return ".nan".to_string();
    }
    if number.is_infinite() {
        return if number.is_sign_negative() {
            "-.inf".to_string()
        } else {
            ".inf".to_string()
        };
    }
    let text = format!("{number}");
    if !text.contains('.') && !text.contains('e') && !text.contains('E') {
        format!("{text}.0")
    } else {
        text
    }
}

fn emit_string(text: &str) -> String {
    if can_plain(text) {
        return text.to_string();
    }
    if text.chars().any(is_double_quote_char) {
        return double_quote(text);
    }
    single_quote(text)
}

fn is_double_quote_char(ch: char) -> bool {
    ch < ' ' || ch == '\u{7f}' || ch == '\u{85}' || ch == '\u{2028}' || ch == '\u{2029}'
}

fn single_quote(text: &str) -> String {
    let mut out = String::from("'");
    for ch in text.chars() {
        if ch == '\'' {
            out.push('\'');
        }
        out.push(ch);
    }
    out.push('\'');
    out
}

fn double_quote(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            ch if ch < ' ' || ch == '\u{7f}' => out.push_str(&format!("\\x{:02x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

/// PyYAML plain-style eligibility for a string scalar.
fn can_plain(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    if text.starts_with(' ') || text.ends_with(' ') {
        return false;
    }
    let mut chars = text.char_indices().peekable();
    let (_, first) = *chars.peek().expect("non-empty");
    if "-?:,[]{}#&*!|>'\"%@`".contains(first) {
        let allowed_dash = first == '-' && text.len() > 1 && !text[1..].starts_with(' ');
        if !allowed_dash {
            return false;
        }
    }
    if text.starts_with("---") || text.starts_with("...") {
        return false;
    }
    for (index, ch) in chars {
        if is_double_quote_char(ch) {
            return false;
        }
        if ch == '#' {
            let previous = text[..index].chars().next_back().unwrap_or('\0');
            if previous == ' ' || previous == '\t' {
                return false;
            }
        }
        if ch == ':' {
            let next = text[index + ch.len_utf8()..].chars().next();
            if next.is_none() || next == Some(' ') || next == Some('\t') {
                return false;
            }
        }
    }
    matches!(resolve_plain(text), YamlValue::Str(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_templates_and_round_trips_pyyaml_layout() {
        let text = "\
kind: Deployment
metadata:
  name: x
spec:
  containers:
    - image: img
      command: [\"/bin/bash\", \"-c\"]
      env:
        - name: A
          value: true
  volumes:
    - name: v
      configMap:
        defaultMode: 0550
---
kind: Service
status:
  loadBalancer: {}
";
        let documents = parse_all(text).expect("parse");
        assert_eq!(documents.len(), 2);
        let first = &documents[0];
        assert_eq!(
            first
                .get("spec")
                .and_then(|spec| spec.get("volumes"))
                .and_then(|volumes| volumes.as_seq())
                .and_then(|items| items[0].get("configMap"))
                .and_then(|config| config.get("defaultMode")),
            Some(&YamlValue::Int(360))
        );
        assert_eq!(
            first
                .get("spec")
                .and_then(|spec| spec.get("containers"))
                .and_then(|items| items.as_seq())
                .and_then(|items| items[0].get("command")),
            Some(&YamlValue::Seq(vec![
                YamlValue::Str("/bin/bash".to_string()),
                YamlValue::Str("-c".to_string())
            ]))
        );
        let rendered = dump_all(&documents);
        let expected = "\
kind: Deployment
metadata:
  name: x
spec:
  containers:
  - image: img
    command:
    - /bin/bash
    - -c
    env:
    - name: A
      value: true
  volumes:
  - name: v
    configMap:
      defaultMode: 360
---
kind: Service
status:
  loadBalancer: {}
";
        assert_eq!(rendered, expected);
    }

    #[test]
    fn quotes_scalars_like_pyyaml() {
        let cases = [
            ("-c", "-c"),
            ("-", "'-'"),
            ("a#b", "a#b"),
            ("a #b", "'a #b'"),
            ("a: b", "'a: b'"),
            ("a:b", "a:b"),
            ("0550", "'0550'"),
            ("080", "080"),
            ("1e3", "1e3"),
            ("yes", "'yes'"),
            ("2Gi", "2Gi"),
            ("/mnt/x", "/mnt/x"),
            ("$X", "$X"),
            ("*x", "'*x'"),
            ("foo ", "'foo '"),
            ("true", "'true'"),
            ("null", "'null'"),
            ("~", "'~'"),
            ("", "''"),
            ("a\tb", "\"a\\tb\""),
            ("a'b", "a'b"),
            ("a\"b", "a\"b"),
            ("x\\y", "x\\y"),
            ("[x]", "'[x]'"),
            ("a,", "a,"),
            ("0.5", "'0.5'"),
            ("-12", "'-12'"),
            ("+3", "'+3'"),
            ("1_000", "'1_000'"),
            ("0x1F", "'0x1F'"),
            (
                "source /mnt/configmap/boot.sh;",
                "source /mnt/configmap/boot.sh;",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(emit_string(input), expected, "input {input:?}");
        }
    }

    #[test]
    fn resolves_implicit_scalar_types() {
        assert_eq!(resolve_plain("0550"), YamlValue::Int(360));
        assert_eq!(resolve_plain("080"), YamlValue::Str("080".to_string()));
        assert_eq!(resolve_plain("1e3"), YamlValue::Str("1e3".to_string()));
        assert_eq!(resolve_plain("1e+3"), YamlValue::Str("1e+3".to_string()));
        assert_eq!(resolve_plain(".5"), YamlValue::Float(0.5));
        assert_eq!(resolve_plain("5."), YamlValue::Float(5.0));
        assert_eq!(resolve_plain("-12"), YamlValue::Int(-12));
        assert_eq!(resolve_plain("off"), YamlValue::Bool(false));
        assert_eq!(resolve_plain("~"), YamlValue::Null);
    }
}
