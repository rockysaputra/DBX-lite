//! vue-i18n message formatting: named interpolation, literal escapes and
//! pipe-separated plural choice.

/// Replaces `{name}` from `args`, turns `{'x'}` literals into `x`, and renders
/// unknown placeholders as an empty string (vue-i18n behavior).
pub fn interpolate(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        // vue-i18n literal `{'...'}`: runs to the closing `'}`, so the text may
        // itself contain `}` (e.g. `{'${number:default text}'}`).
        if let Some(body) = after.strip_prefix('\'') {
            if let Some(close) = body.find("'}") {
                out.push_str(&body[..close]);
                rest = &body[close + 2..];
                continue;
            }
        }
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let inner = &after[..end];
        // Unknown names render as an empty string, as vue-i18n does.
        if let Some((_, v)) = args.iter().find(|(k, _)| *k == inner.trim()) {
            out.push_str(v);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// vue-i18n `pluralDefault` choice over `|`-separated forms (no `|`: unchanged).
pub fn select_plural(template: &str, n: i64) -> &str {
    if !template.contains('|') {
        return template;
    }
    let forms: Vec<&str> = template.split('|').map(str::trim).collect();
    let n = n.unsigned_abs();
    let idx = match forms.len() {
        1 => 0,
        2 => usize::from(n != 1),
        _ => {
            if n == 0 {
                0
            } else {
                (n as usize).min(2)
            }
        }
    };
    forms[idx.min(forms.len() - 1)]
}
