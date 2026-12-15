//! GFM splits cells before parsing inline code. Accept unescaped pipes in
//! code spans when doing so restores the table's declared column count.

use std::borrow::Cow;

pub fn escape_code_pipes(content: &str) -> Cow<'_, str> {
    if !content.contains('|') || !content.contains('`') {
        return Cow::Borrowed(content);
    }

    let mut output = String::new();
    let mut copied = 0;
    let mut fence: Option<&str> = None;
    let mut offset = 0;
    let mut columns = None;
    let mut lines = content.split_inclusive('\n').peekable();
    let mut pipes = Vec::new();
    while let Some(line) = lines.next() {
        let start = offset;
        offset += line.len();
        if line.starts_with("    ") || line.starts_with('\t') {
            columns = None;
            continue;
        }
        let trimmed = line.trim_start();
        if let Some(marker) = fence {
            if let Some(rest) = trimmed.strip_prefix(marker)
                && rest
                    .trim_start_matches(marker.as_bytes()[0] as char)
                    .trim()
                    .is_empty()
            {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let ch = trimmed.as_bytes()[0] as char;
            let (marker, info) =
                trimmed.split_at(trimmed.len() - trimmed.trim_start_matches(ch).len());
            if ch == '~' || !info.contains('`') {
                fence = Some(marker);
                columns = None;
                continue;
            }
        }
        if !line.contains('|') {
            columns = None;
            continue;
        }

        if columns.is_some() && !line.contains('`') {
            continue;
        }
        // A header must agree with the delimiter row. A ragged body row
        // stays as written and doesn't change how later rows are parsed.
        let Some(expected) =
            columns.or_else(|| lines.peek().and_then(|next| delimiter_columns(next)))
        else {
            continue;
        };
        pipes.clear();
        if scan_row(trimmed.trim_end(), &mut pipes) != expected {
            continue;
        }
        columns = Some(expected);
        let start = start + (line.len() - trimmed.len());
        for &pipe in &pipes {
            let at = start + pipe;
            output.push_str(&content[copied..at]);
            output.push('\\');
            copied = at;
        }
    }
    if copied == 0 {
        return Cow::Borrowed(content);
    }
    output.push_str(&content[copied..]);
    Cow::Owned(output)
}

fn delimiter_columns(line: &str) -> Option<usize> {
    let line = line.trim();
    if !line.contains('|') {
        return None;
    }
    let line = line.strip_prefix('|').unwrap_or(line);
    let line = line.strip_suffix('|').unwrap_or(line);
    let mut columns = 0;
    for cell in line.split('|') {
        let cell = cell.trim();
        let cell = cell.strip_prefix(':').unwrap_or(cell);
        let cell = cell.strip_suffix(':').unwrap_or(cell);
        if cell.is_empty() || !cell.bytes().all(|b| b == b'-') {
            return None;
        }
        columns += 1;
    }
    Some(columns)
}

// Record only pipes inside a closed span. Backtick runs of another
// length are literal inside code, as are backslashes before closing ticks.
fn scan_row(line: &str, pipes: &mut Vec<usize>) -> usize {
    let bytes = line.as_bytes();
    let mut columns = 1;
    let mut ticks = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'`' => {
                let start = i;
                while bytes.get(i) == Some(&b'`') {
                    i += 1;
                }
                if ticks == 0 {
                    ticks = i - start;
                } else if ticks == i - start {
                    ticks = 0;
                }
                continue;
            }
            b'\\' if ticks == 0 || matches!(bytes.get(i + 1), Some(b'\\' | b'|')) => i += 1,
            b'|' if ticks != 0 => pipes.push(i),
            b'|' if i != 0 && i + 1 != bytes.len() => columns += 1,
            _ => {}
        }
        i += 1;
    }
    if ticks != 0 {
        return 0;
    }
    columns
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protects_only_code_pipes_in_headers_and_rows() {
        let content = "  `x|y` | 标签\n:--|--:\n  ``a`|b|c`` | `d\\|e` and `f|g`\n\n`outside|code`";
        let expected =
            "  `x\\|y` | 标签\n:--|--:\n  ``a`\\|b\\|c`` | `d\\|e` and `f\\|g`\n\n`outside|code`";
        for newline in ["\n", "\r\n"] {
            let content = content.replace('\n', newline);
            let expected = expected.replace('\n', newline);
            assert_eq!(escape_code_pipes(&content), expected);
            assert!(matches!(escape_code_pipes(&expected), Cow::Borrowed(_)));
        }
    }

    #[test]
    fn leaves_ambiguous_rows_and_literal_examples_alone() {
        for content in [
            "`a|b` and `c|d`\n",
            "| a | b |\n| - | - |\n| `x|y | z |\n| \\`a|b` | c |\n",
            "a | b\n- | -\n`one|two`\n`x|y` | z | extra\n",
            "a | b\n---|invalid\n`x|y` | z\n",
            "````md\na | b\n- | -\n`x|y` | z\n````",
            "~~~\n| a |\n| - |\n| `x|y` |\n~~~",
            "    a | b\n    - | -\n    `x|y` | z\n",
        ] {
            assert!(
                matches!(escape_code_pipes(content), Cow::Borrowed(_)),
                "{content}"
            );
        }
    }

    #[test]
    fn handles_multiple_tables_and_backslash_parity() {
        let source = "| A |\n| - |\n| `a\\\\|b` |\n\nA | B\n- | -\n`x|y` | `z|w`";
        assert_eq!(
            escape_code_pipes(source),
            "| A |\n| - |\n| `a\\\\\\|b` |\n\nA | B\n- | -\n`x\\|y` | `z\\|w`"
        );
    }
}
