//! Strict XML and static SVG validation for plugin icons.
//!
//! Icons arrive from remote discovery, configured indexes, and plugin archives,
//! and the client renders them as images. A document is therefore accepted only
//! when it is well-formed XML 1.0 and uses the static subset below: active
//! content, external references, and markup that a browser would parse into
//! something other than a static drawing are refused whole instead of being
//! sanitized into a different document. This module owns that decision for every
//! icon path; [`super::validate::safe_icon`] recognizes raster bytes and sends
//! SVG bytes here.
//!
//! The reader is a small zero-dependency tokenizer with an explicit element
//! whitelist. It checks UTF-8 and XML characters, refuses declarations other
//! than an optional leading `<?xml ...?>`, checks the element stack and
//! well-formed attributes, decodes the predefined entities and numeric
//! character references, and refuses event attributes, URL schemes, external
//! references, and `url(...)` values that do not name a local fragment. Element
//! count and nesting depth are bounded so a crafted document cannot spend
//! unbounded work.

/// The SVG XML namespace a default `xmlns` declaration may name.
const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";
/// The XLink namespace a `xmlns:xlink` declaration may name.
const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";
/// The most elements one icon may hold.
const MAX_ELEMENTS: usize = 4_096;
/// The deepest one element may nest, counting the root as depth one.
const MAX_DEPTH: usize = 64;
/// The longest XML name an element or attribute may carry.
const MAX_NAME_BYTES: usize = 128;
/// The most attributes one element may carry.
const MAX_ATTRIBUTES: usize = 256;
/// The longest local fragment identifier a reference may name.
const MAX_FRAGMENT_BYTES: usize = 256;
/// The values an attribute may not carry after ASCII control and whitespace are
/// removed and ASCII letters are folded to lowercase.
const FORBIDDEN_VALUE_PARTS: [&str; 8] = [
    "javascript:",
    "vbscript:",
    "data:",
    "http:",
    "https:",
    "//",
    "@import",
    "expression(",
];
/// CSS functions inside a `style` attribute that can accept bare string URLs
/// without `url(...)`. Checked only on `style` so prose attributes such as
/// `aria-label="Logo image (dark)"` are never misclassified.
const FORBIDDEN_STYLE_FUNCTIONS: [&str; 3] = ["image-set(", "image(", "src("];
/// The elements a static SVG icon may contain.
///
/// Active or embedded content is not on this list and is refused with it:
/// `script`, `foreignObject`, `a`, `style`, `image`, `feImage`, `animate`,
/// `animateTransform`, `animateMotion`, `set`, `handler`, `iframe`, `embed`,
/// `object`, `audio`, `video`, `canvas`, `link`, `meta`, `base`, and any HTML
/// element.
fn allowed_element(name: &str) -> bool {
    matches!(
        name,
        "svg"
            | "g"
            | "defs"
            | "symbol"
            | "title"
            | "desc"
            | "path"
            | "rect"
            | "circle"
            | "ellipse"
            | "line"
            | "polyline"
            | "polygon"
            | "text"
            | "tspan"
            | "linearGradient"
            | "radialGradient"
            | "stop"
            | "clipPath"
            | "mask"
            | "pattern"
            | "filter"
            | "feGaussianBlur"
            | "feOffset"
            | "feBlend"
            | "feColorMatrix"
            | "feComposite"
            | "feFlood"
            | "feMerge"
            | "feMergeNode"
            | "feDropShadow"
            | "use"
    )
}

/// Whether the bytes are a well-formed static SVG document this client may
/// render.
pub(super) fn safe_svg(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if !text.chars().all(valid_character) {
        return false;
    }

    Document::new(text).validate().is_ok()
}

/// Why the tokenizer refused a document. The cause is deliberately not
/// reported: an icon is display data, and the whitelist refuses it whole.
#[derive(Debug)]
struct Invalid;

type Check<T> = Result<T, Invalid>;

/// Whether the character is legal in XML character data for this reader.
///
/// Tab, line feed, and carriage return are the only C0 controls XML 1.0 allows
/// in content; every other control character and the two noncharacters are
/// refused so a document cannot hide bytes from the checks below.
fn valid_character(character: char) -> bool {
    (matches!(character, '\t' | '\n' | '\r') || !character.is_control())
        && !matches!(character, '\u{fffe}' | '\u{ffff}')
}

/// Whether the character is XML whitespace.
fn is_space(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\r' | '\n')
}

/// One XML document being tokenized.
struct Document<'a> {
    /// The document text, with a leading byte order mark already removed.
    text: &'a str,
    /// The byte offset of the next character.
    position: usize,
    /// The open elements, innermost last.
    stack: Vec<&'a str>,
    /// How many elements have started, whether or not they are still open.
    elements: usize,
    /// Whether the root element has started.
    root_seen: bool,
    /// Whether an XLink namespace was declared on the root element.
    xlink_declared: bool,
}

impl<'a> Document<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            text,
            position: 0,
            stack: Vec::new(),
            elements: 0,
            root_seen: false,
            xlink_declared: false,
        }
    }

    /// The next character, when the document has one.
    fn peek(&self) -> Option<char> {
        self.text[self.position..].chars().next()
    }

    /// Whether the next bytes are the given ASCII prefix.
    fn starts_with(&self, prefix: &str) -> bool {
        self.text[self.position..].starts_with(prefix)
    }

    /// Skips XML whitespace and answers how many characters were skipped.
    fn skip_space(&mut self) -> usize {
        let start = self.position;
        while self.peek().is_some_and(is_space) {
            self.position += 1;
        }
        self.position - start
    }

    /// Parses the whole document: optional declaration, one root element, and
    /// only whitespace or comments around it.
    fn validate(mut self) -> Check<()> {
        if self.starts_with("<?xml") {
            self.parse_xml_declaration()?;
        }
        loop {
            self.skip_space();
            if self.position >= self.text.len() {
                return Err(Invalid);
            }
            if self.starts_with("<!--") {
                self.skip_comment()?;
            } else if self.starts_with("<?") || self.starts_with("<!") {
                // A processing instruction beyond the XML declaration, a
                // doctype, an entity declaration, or a CDATA section.
                return Err(Invalid);
            } else if self.peek() == Some('<') {
                break;
            } else {
                return Err(Invalid);
            }
        }

        self.parse_start_tag()?;
        while !self.stack.is_empty() {
            if self.position >= self.text.len() {
                return Err(Invalid);
            }
            if self.starts_with("<!--") {
                self.skip_comment()?;
            } else if self.starts_with("</") {
                self.parse_end_tag()?;
            } else if self.starts_with("<!") || self.starts_with("<?") {
                return Err(Invalid);
            } else if self.peek() == Some('<') {
                self.parse_start_tag()?;
            } else {
                self.parse_text()?;
            }
        }

        loop {
            self.skip_space();
            if self.position >= self.text.len() {
                break;
            }
            if self.starts_with("<!--") {
                self.skip_comment()?;
            } else {
                return Err(Invalid);
            }
        }
        if !self.root_seen {
            return Err(Invalid);
        }
        Ok(())
    }

    /// Parses the optional leading `<?xml ...?>` declaration.
    ///
    /// The XML declaration is the one processing instruction an SVG icon may
    /// carry, and only at the very beginning; `<?xml-stylesheet ...?>` and every
    /// other target are refused.
    fn parse_xml_declaration(&mut self) -> Check<()> {
        self.position += 5;
        if !self.peek().is_some_and(is_space) {
            return Err(Invalid);
        }
        let body_start = self.position;
        let rest = &self.text[body_start..];
        let Some(end) = rest.find("?>") else {
            return Err(Invalid);
        };
        let body = &rest[..end];
        if body.contains('<') {
            return Err(Invalid);
        }
        validate_declaration_body(body)?;
        self.position = body_start + end + 2;
        Ok(())
    }

    /// Skips one XML comment.
    fn skip_comment(&mut self) -> Check<()> {
        self.position += 4;
        let rest = &self.text[self.position..];
        let Some(end) = rest.find("-->") else {
            return Err(Invalid);
        };
        let body = &rest[..end];
        if body.contains("--") || body.ends_with('-') {
            return Err(Invalid);
        }
        self.position += end + 3;
        Ok(())
    }

    /// Parses one start tag, checks it, and pushes it unless it is self-closing.
    fn parse_start_tag(&mut self) -> Check<()> {
        if self.peek() != Some('<') {
            return Err(Invalid);
        }
        self.position += 1;
        let name = self.parse_name()?;
        if name.contains(':') || !allowed_element(name) {
            return Err(Invalid);
        }
        let root = self.stack.is_empty();
        if root && (self.root_seen || name != "svg") {
            return Err(Invalid);
        }
        self.elements += 1;
        if self.elements > MAX_ELEMENTS {
            return Err(Invalid);
        }

        let mut attributes: Vec<(&'a str, String)> = Vec::new();
        let self_closing = loop {
            let had_space = self.skip_space() > 0;
            if self.peek() == Some('>') {
                self.position += 1;
                break false;
            }
            if self.starts_with("/>") {
                self.position += 2;
                break true;
            }
            if !had_space || self.peek() == Some('/') {
                return Err(Invalid);
            }
            if attributes.len() >= MAX_ATTRIBUTES {
                return Err(Invalid);
            }
            let attribute = self.parse_name()?;
            if attributes
                .iter()
                .any(|(existing, _)| *existing == attribute)
            {
                return Err(Invalid);
            }
            self.skip_space();
            if self.peek() != Some('=') {
                return Err(Invalid);
            }
            self.position += 1;
            self.skip_space();
            let value = self.parse_attribute_value()?;
            attributes.push((attribute, value));
        };

        self.check_attributes(name, root, &attributes)?;
        if root {
            self.root_seen = true;
        }
        if self.stack.len() >= MAX_DEPTH {
            return Err(Invalid);
        }
        if !self_closing {
            self.stack.push(name);
        }
        Ok(())
    }

    /// Parses one quoted attribute value and decodes its entity references.
    fn parse_attribute_value(&mut self) -> Check<String> {
        let quote = match self.peek() {
            Some('"') => '"',
            Some('\'') => '\'',
            _ => return Err(Invalid),
        };
        self.position += 1;
        let start = self.position;
        loop {
            let Some(character) = self.peek() else {
                return Err(Invalid);
            };
            if character == quote {
                break;
            }
            if character == '<' {
                return Err(Invalid);
            }
            self.position += character.len_utf8();
        }
        let raw = &self.text[start..self.position];
        self.position += 1;
        decode_entities(raw)
    }

    /// Parses one element name.
    fn parse_name(&mut self) -> Check<&'a str> {
        let start = self.position;
        let Some(first) = self.peek() else {
            return Err(Invalid);
        };
        if !(first.is_ascii_alphabetic() || matches!(first, '_' | ':')) {
            return Err(Invalid);
        }
        self.position += 1;
        while let Some(character) = self.peek() {
            if !(character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.' | ':')) {
                break;
            }
            self.position += 1;
        }
        let name = &self.text[start..self.position];
        if name.len() > MAX_NAME_BYTES {
            return Err(Invalid);
        }
        Ok(name)
    }

    /// Checks one element's attributes against the namespace, event, reference,
    /// and value rules.
    fn check_attributes(
        &mut self,
        element: &str,
        root: bool,
        attributes: &[(&'a str, String)],
    ) -> Check<()> {
        let mut xlink_declared = self.xlink_declared;
        for (name, value) in attributes {
            if *name == "xmlns" {
                if !root || value != SVG_NAMESPACE {
                    return Err(Invalid);
                }
            } else if *name == "xmlns:xlink" {
                if !root || value != XLINK_NAMESPACE {
                    return Err(Invalid);
                }
                xlink_declared = true;
            } else if name.starts_with("xmlns:") {
                return Err(Invalid);
            }
        }
        if root {
            self.xlink_declared = xlink_declared;
        }

        let mut href_seen = false;
        for (name, value) in attributes {
            if *name == "xmlns" || name.starts_with("xmlns:") {
                // Namespace declarations were checked above and carry the
                // namespace URL themselves, so the value scan below does not
                // read them as an external reference.
                continue;
            }
            if starts_with_event_prefix(name) {
                return Err(Invalid);
            }
            if *name == "xlink:href" {
                if !self.xlink_declared {
                    return Err(Invalid);
                }
                href_seen = true;
                if !is_local_fragment(value) {
                    return Err(Invalid);
                }
            } else if name.starts_with("xlink:") {
                return Err(Invalid);
            } else if *name == "href" {
                href_seen = true;
                if !is_local_fragment(value) {
                    return Err(Invalid);
                }
            } else if matches!(*name, "xml:space" | "xml:lang") {
                // The built-in XML namespace's text attributes carry no
                // reference; their values still pass the scan below.
            } else if name.starts_with("xml:") || name.contains(':') {
                return Err(Invalid);
            }
            if value.contains('\\') {
                // A CSS escape could spell a URL or a scheme the checks below
                // never see; static icons spell their values plainly.
                return Err(Invalid);
            }
            if !value_is_safe(value) {
                return Err(Invalid);
            }
            if *name == "style" && !style_value_is_safe(value) {
                return Err(Invalid);
            }
        }
        // A `use` element names what it reuses; without a local reference it
        // has no static target to draw.
        if element == "use" && !href_seen {
            return Err(Invalid);
        }
        Ok(())
    }

    /// Parses one end tag and matches it against the open element stack.
    fn parse_end_tag(&mut self) -> Check<()> {
        self.position += 2;
        let name = self.parse_name()?;
        self.skip_space();
        if self.peek() != Some('>') {
            return Err(Invalid);
        }
        self.position += 1;
        if self.stack.pop() != Some(name) {
            return Err(Invalid);
        }
        Ok(())
    }

    /// Parses character data between tags.
    fn parse_text(&mut self) -> Check<()> {
        let start = self.position;
        while let Some(character) = self.peek() {
            if character == '<' {
                break;
            }
            self.position += character.len_utf8();
        }
        let raw = &self.text[start..self.position];
        if raw.is_empty() || raw.contains("]]>") {
            return Err(Invalid);
        }
        // Text is data, not markup: entities must still be well formed, but
        // words such as `onload = 1` in a description are ordinary text.
        decode_entities(raw).map(|_| ())
    }
}

/// Checks the pseudo-attributes of an XML declaration.
fn validate_declaration_body(body: &str) -> Check<()> {
    let bytes = body.as_bytes();
    let mut position = 0;
    let mut order = 0_u8;
    let mut version_seen = false;
    loop {
        let space_start = position;
        while position < bytes.len() && is_space_byte(bytes[position]) {
            position += 1;
        }
        if position == bytes.len() {
            break;
        }
        if order > 0 && position == space_start {
            return Err(Invalid);
        }
        let name_start = position;
        while position < bytes.len() && bytes[position].is_ascii_alphabetic() {
            position += 1;
        }
        let name = &body[name_start..position];
        if name.is_empty() {
            return Err(Invalid);
        }
        while position < bytes.len() && is_space_byte(bytes[position]) {
            position += 1;
        }
        if position >= bytes.len() || bytes[position] != b'=' {
            return Err(Invalid);
        }
        position += 1;
        while position < bytes.len() && is_space_byte(bytes[position]) {
            position += 1;
        }
        let quote = match bytes.get(position) {
            Some(b'"') => b'"',
            Some(b'\'') => b'\'',
            _ => return Err(Invalid),
        };
        position += 1;
        let value_start = position;
        while position < bytes.len() && bytes[position] != quote {
            if matches!(bytes[position], b'<' | b'&') {
                return Err(Invalid);
            }
            position += 1;
        }
        if position >= bytes.len() {
            return Err(Invalid);
        }
        let value = &body[value_start..position];
        position += 1;
        match name {
            "version" if !version_seen => {
                if value != "1.0" {
                    return Err(Invalid);
                }
                version_seen = true;
                order = 1;
            }
            "encoding" if order == 1 => {
                if !valid_encoding(value) {
                    return Err(Invalid);
                }
                order = 2;
            }
            "standalone" if (1..=2).contains(&order) => {
                if !matches!(value, "yes" | "no") {
                    return Err(Invalid);
                }
                order = 3;
            }
            _ => return Err(Invalid),
        }
    }
    if !version_seen {
        return Err(Invalid);
    }
    Ok(())
}

/// Whether the text is an encoding name this UTF-8 reader accepts in a
/// declaration.
///
/// The document bytes were already validated as UTF-8, so declaring another
/// encoding (such as `Shift_JIS` or `UTF-16`) would disagree with what was
/// inspected.
fn valid_encoding(value: &str) -> bool {
    value.eq_ignore_ascii_case("utf-8") || value.eq_ignore_ascii_case("us-ascii")
}

/// Whether the byte is XML whitespace.
fn is_space_byte(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

/// Whether the attribute name begins with `on`, ASCII case-insensitively: an
/// event handler attribute, refused by its real XML name.
fn starts_with_event_prefix(name: &str) -> bool {
    name.len() >= 2 && name.as_bytes()[..2].eq_ignore_ascii_case(b"on")
}

/// Whether the text is a local fragment reference: `#` and a non-empty XML
/// identifier.
fn is_local_fragment(value: &str) -> bool {
    let Some(identifier) = value.strip_prefix('#') else {
        return false;
    };
    !identifier.is_empty()
        && identifier.len() <= MAX_FRAGMENT_BYTES
        && identifier.chars().all(|character| {
            character.is_alphanumeric() || matches!(character, '_' | '-' | '.' | ':')
        })
}

/// Whether every `url(...)` in the value names a local fragment, and the value
/// otherwise passes the scheme, external-reference, and import checks.
fn value_is_safe(value: &str) -> bool {
    let normalized: String = value
        .chars()
        .filter(|character| !(character.is_control() || character.is_whitespace()))
        .map(|character| character.to_ascii_lowercase())
        .collect();
    if FORBIDDEN_VALUE_PARTS
        .iter()
        .any(|part| normalized.contains(part))
    {
        return false;
    }
    urls_are_local(value)
}

/// Whether a `style` attribute avoids CSS `<image>` / `src()` functions that
/// can reference URLs without `url(...)`.
fn style_value_is_safe(value: &str) -> bool {
    let normalized: String = value
        .chars()
        .filter(|character| !(character.is_control() || character.is_whitespace()))
        .map(|character| character.to_ascii_lowercase())
        .collect();
    !FORBIDDEN_STYLE_FUNCTIONS
        .iter()
        .any(|part| normalized.contains(part))
}

/// Whether every CSS `url(...)` function in the value wraps a local fragment.
fn urls_are_local(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    let mut offset = 0;
    while let Some(found) = lower[offset..].find("url(") {
        let start = offset + found;
        let after = &value[start + 4..];
        let Some(close) = after.find(')') else {
            return false;
        };
        let inner = after[..close].trim();
        let inner = strip_matching_quotes(inner).unwrap_or(inner).trim();
        if !is_local_fragment(inner) {
            return false;
        }
        offset = start + 4 + close + 1;
    }
    true
}

/// Removes one matching pair of single or double quotes.
fn strip_matching_quotes(text: &str) -> Option<&str> {
    ['"', '\''].into_iter().find_map(|quote| {
        text.strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
    })
}

/// Decodes the predefined XML entities and numeric character references.
///
/// Unknown named entities and malformed or out-of-range numeric references are
/// refused: this reader accepts no doctype, so no other entity can be declared.
fn decode_entities(raw: &str) -> Check<String> {
    let mut decoded = String::with_capacity(raw.len());
    let mut position = 0;
    while position < raw.len() {
        let character = raw[position..].chars().next().ok_or(Invalid)?;
        if character != '&' {
            decoded.push(character);
            position += character.len_utf8();
            continue;
        }
        let rest = &raw[position + 1..];
        let Some(end) = rest.find(';') else {
            return Err(Invalid);
        };
        if end > 16 {
            return Err(Invalid);
        }
        let name = &rest[..end];
        let decoded_character = match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ if name.starts_with("#x") || name.starts_with("#X") => {
                let digits = &name[2..];
                if digits.is_empty()
                    || digits.len() > 8
                    || !digits.bytes().all(|byte| byte.is_ascii_hexdigit())
                {
                    return Err(Invalid);
                }
                let code = u32::from_str_radix(digits, 16).map_err(|_| Invalid)?;
                numeric_character(code)?
            }
            _ if name.starts_with('#') => {
                let digits = &name[1..];
                if digits.is_empty()
                    || digits.len() > 10
                    || !digits.bytes().all(|byte| byte.is_ascii_digit())
                {
                    return Err(Invalid);
                }
                let code = digits.parse::<u32>().map_err(|_| Invalid)?;
                numeric_character(code)?
            }
            _ => return Err(Invalid),
        };
        decoded.push(decoded_character);
        position += 1 + end + 1;
    }
    Ok(decoded)
}

/// Returns the character a numeric reference names, when it is a legal XML
/// character this reader allows.
fn numeric_character(code: u32) -> Check<char> {
    let character = char::from_u32(code).ok_or(Invalid)?;
    if valid_character(character) {
        Ok(character)
    } else {
        Err(Invalid)
    }
}
