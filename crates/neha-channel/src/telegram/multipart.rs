//! Pure-Rust `multipart/form-data` encoder for Telegram media uploads.
//!
//! `neha-channel` intentionally keeps its dependency surface narrow without
//! `reqwest/multipart`; this encoder constructs RFC 7578 multipart bodies in
//! memory with a random boundary and sanitized header parameters.

/// Builds one `multipart/form-data` request body.
pub(crate) struct MultipartForm {
    boundary: String,
    body: Vec<u8>,
}

impl MultipartForm {
    /// Creates an empty form with a random boundary.
    pub(crate) fn new() -> Self {
        Self::with_boundary(format!(
            "----NehaTelegram{:016x}{:016x}",
            rand::random::<u64>(),
            rand::random::<u64>()
        ))
    }

    /// Creates an empty form with a caller-supplied boundary (used in tests).
    pub(crate) fn with_boundary(boundary: String) -> Self {
        Self {
            boundary,
            body: Vec::new(),
        }
    }

    /// Appends one UTF-8 form text field.
    pub(crate) fn text(&mut self, name: &str, value: &str) {
        self.body.extend_from_slice(b"--");
        self.body.extend_from_slice(self.boundary.as_bytes());
        self.body
            .extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        self.body
            .extend_from_slice(escape_header_param(name).as_bytes());
        self.body.extend_from_slice(b"\"\r\n\r\n");
        self.body.extend_from_slice(value.as_bytes());
        self.body.extend_from_slice(b"\r\n");
    }

    /// Appends one binary file part.
    pub(crate) fn file(&mut self, name: &str, filename: &str, content_type: &str, bytes: &[u8]) {
        let safe_name = escape_header_param(name);
        let safe_filename = escape_header_param(filename);
        let safe_type = sanitize_header_value(content_type);
        self.body.extend_from_slice(b"--");
        self.body.extend_from_slice(self.boundary.as_bytes());
        self.body
            .extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        self.body.extend_from_slice(safe_name.as_bytes());
        self.body.extend_from_slice(b"\"; filename=\"");
        self.body.extend_from_slice(safe_filename.as_bytes());
        self.body.extend_from_slice(b"\"\r\nContent-Type: ");
        self.body.extend_from_slice(safe_type.as_bytes());
        self.body.extend_from_slice(b"\r\n\r\n");
        self.body.extend_from_slice(bytes);
        self.body.extend_from_slice(b"\r\n");
    }

    /// Finalizes the multipart body and returns `(Content-Type, body_bytes)`.
    pub(crate) fn finish(mut self) -> (String, Vec<u8>) {
        self.body.extend_from_slice(b"--");
        self.body.extend_from_slice(self.boundary.as_bytes());
        self.body.extend_from_slice(b"--\r\n");
        (
            format!("multipart/form-data; boundary={}", self.boundary),
            self.body,
        )
    }
}

fn escape_header_param(value: &str) -> String {
    value
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\0'))
        .map(|c| match c {
            '"' => "'".to_owned(),
            '\\' => "_".to_owned(),
            other => other.to_string(),
        })
        .collect()
}

fn sanitize_header_value(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\0'))
        .collect();
    if cleaned.trim().is_empty() {
        "application/octet-stream".to_owned()
    } else {
        cleaned
    }
}
