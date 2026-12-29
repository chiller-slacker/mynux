//! `std.csv` — RFC 4180-style CSV parsing and serialization, implemented as a
//! pure helper behind the runtime.
//!
//! Parsing rules:
//!
//! * Comma is the only field delimiter; double quotes (`"`) quote fields.
//! * A doubled double quote (`""`) inside a quoted field encodes one `"`.
//! * A quoted field may contain CR, LF, or CRLF; those bytes are preserved.
//! * Outside quotes, CRLF, CR, and LF each end a record.
//! * An empty input parses to `[]` (no records).
//! * Rejected explicitly: an unclosed quoted field, and any non-delimiter /
//!   non-newline character appearing after a closing quote (garbage after the
//!   closing quote).
//!
//! Serialization rules:
//!
//! * Comma delimiter, CRLF record separator.
//! * A field containing `,`, `"`, CR, or LF is wrapped in double quotes and
//!   internal `"` doubled.

/// Parse CSV text into rows of text fields.
pub fn parse(text: &str) -> Result<Vec<Vec<String>>, String> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut fields: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    // Just exited a quoted section inside the current field: the next
    // character must be a delimiter or a record break.
    let mut after_quote = false;

    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            match c {
                '"' => match chars.peek() {
                    Some('"') => {
                        field.push('"');
                        chars.next();
                    }
                    _ => {
                        in_quotes = false;
                        after_quote = true;
                    }
                },
                _ => field.push(c),
            }
        } else if after_quote {
            match c {
                ',' => {
                    fields.push(std::mem::take(&mut field));
                    after_quote = false;
                }
                '\r' => {
                    if matches!(chars.peek(), Some('\n')) {
                        chars.next();
                    }
                    fields.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut fields));
                    after_quote = false;
                }
                '\n' => {
                    fields.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut fields));
                    after_quote = false;
                }
                other => {
                    return Err(format!(
                        "CSV 闭合引号后出现非法字符 '{}'（字段内容附近）",
                        other
                    ));
                }
            }
        } else {
            match c {
                '"' => in_quotes = true,
                ',' => fields.push(std::mem::take(&mut field)),
                '\r' => {
                    if matches!(chars.peek(), Some('\n')) {
                        chars.next();
                    }
                    fields.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut fields));
                }
                '\n' => {
                    fields.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut fields));
                }
                other => field.push(other),
            }
        }
    }

    if in_quotes {
        return Err("CSV 存在未闭合的引号".to_string());
    }

    // Flush the final record, but do not emit an extra empty record for a
    // trailing newline (the delimiter already ended the previous record).
    if !field.is_empty() || !fields.is_empty() {
        fields.push(field);
        rows.push(fields);
    }

    Ok(rows)
}

/// Quote one field for serialization when needed.
fn quote_field(field: &str) -> String {
    if field.contains([',', '"', '\r', '\n']) {
        let mut out = String::with_capacity(field.len() + 2);
        out.push('"');
        out.push_str(&field.replace('"', "\"\""));
        out.push('"');
        out
    } else {
        field.to_string()
    }
}

/// Serialize rows of text fields to CSV text.  The runtime validates that the
/// input is a list of lists of Text before calling this.
pub fn stringify(rows: &[Vec<String>]) -> String {
    let mut out = String::new();
    for (i, row) in rows.iter().enumerate() {
        if i > 0 {
            out.push_str("\r\n");
        }
        let parts: Vec<String> = row.iter().map(|f| quote_field(f)).collect();
        out.push_str(&parts.join(","));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: &str) -> String {
        x.to_string()
    }

    #[test]
    fn parse_simple_rows() {
        assert_eq!(
            parse("a,b,c\n1,2,3").unwrap(),
            vec![
                vec![s("a"), s("b"), s("c")],
                vec![s("1"), s("2"), s("3")],
            ]
        );
    }

    #[test]
    fn parse_empty_input_and_trailing_newline() {
        assert!(parse("").unwrap().is_empty());
        assert_eq!(parse("a,b\n").unwrap(), vec![vec![s("a"), s("b")]]);
    }

    #[test]
    fn parse_quoted_field_with_comma_and_escaped_quote() {
        let rows = parse("\"x,y\",\"she said \"\"hi\"\"\"\n").unwrap();
        assert_eq!(rows, vec![vec![s("x,y"), s("she said \"hi\"")]]);
    }

    #[test]
    fn parse_quoted_field_preserves_newlines() {
        let rows = parse("\"line1\nline2\",b\r\nc,d").unwrap();
        assert_eq!(
            rows,
            vec![vec![s("line1\nline2"), s("b")], vec![s("c"), s("d")]]
        );
    }

    #[test]
    fn parse_rejects_unclosed_quote() {
        assert!(parse("\"abc,def").is_err());
    }

    #[test]
    fn parse_rejects_garbage_after_closing_quote() {
        assert!(parse("ab\"cd\"ef,g").is_err());
    }

    #[test]
    fn stringify_quotes_only_when_needed_and_roundtrips() {
        let rows = vec![
            vec![s("name"), s("note")],
            vec![s("a,b"), s("plain")],
            vec![s("she said \"hi\""), s("x\ny")],
        ];
        let csv = stringify(&rows);
        assert_eq!(
            csv,
            "name,note\r\n\"a,b\",plain\r\n\"she said \"\"hi\"\"\",\"x\ny\""
        );
        let back = parse(&csv).unwrap();
        assert_eq!(back, rows);
    }

    #[test]
    fn stringify_empty_rows_is_empty_text() {
        assert_eq!(stringify(&[]), "");
    }
}
