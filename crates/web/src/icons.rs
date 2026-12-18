//! The game's icons (`icons.svg`, inlined in the page): drawn by name.

/// The HTML of the icon called `name`.
pub fn icon(name: &str) -> String {
    format!(r##"<svg class="ico" aria-hidden="true"><use href="#i-{name}"/></svg>"##)
}

/// A HUD text as HTML, with the icons its `:name:`s stand for.
pub fn rich(text: &str) -> String {
    let text = crate::escape(text);
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(i) = rest.find(':') {
        let after = &rest[i + 1..];
        let name = after.find(':').map(|n| &after[..n]).filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'));
        out.push_str(&rest[..i]);
        match name {
            Some(n) => {
                out.push_str(&icon(n));
                rest = &after[n.len() + 1..];
            }
            None => {
                out.push(':');
                rest = after;
            }
        }
    }
    out + rest
}
