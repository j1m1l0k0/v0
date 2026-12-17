/// Quote `text` as one PowerShell single-quoted string. PowerShell reads
/// U+2018, U+2019, U+201A and U+201B as a single quote too, so each is doubled.
pub(crate) fn ps_single_quote(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('\'');
    for c in text.chars() {
        quoted.push(c);
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            quoted.push(c);
        }
    }
    quoted.push('\'');
    quoted
}
