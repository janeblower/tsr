//! What the answers of S3 and of Torznab take of XML: elements and attributes, by their names.

/// The insides of all elements of this name, one after another.
pub fn elements<'a>(xml: &'a str, name: &str) -> impl Iterator<Item = &'a str> {
    let (open, close) = (format!("<{name}>"), format!("</{name}>"));
    let mut rest = xml;
    std::iter::from_fn(move || {
        let (_, inside) = rest.split_once(&open)?;
        let (inside, after) = inside.split_once(&close)?;
        rest = after;
        Some(inside)
    })
}

/// The attributes and the insides of all elements of this name, which may have attributes.
pub fn tags<'a>(xml: &'a str, name: &str) -> impl Iterator<Item = (&'a str, &'a str)> {
    let (open, close) = (format!("<{name}"), format!("</{name}>"));
    let mut rest = xml;
    std::iter::from_fn(move || {
        loop {
            (_, rest) = rest.split_once(&open)?;
            // Otherwise the name only starts like this one.
            if rest.starts_with([' ', '\t', '\r', '\n', '/', '>']) {
                break;
            }
        }
        let mut quote = None;
        let end = rest.find(|it| {
            match quote {
                Some(open) if open == it => quote = None,
                None if it == '"' || it == '\'' => quote = Some(it),
                _ => {}
            }
            quote.is_none() && it == '>'
        })?;
        let (attributes, after) = (&rest[..end], &rest[end + 1..]);
        if let Some(attributes) = attributes.strip_suffix('/') {
            rest = after;
            return Some((attributes, ""));
        }
        let (inside, after) = after.split_once(&close)?;
        rest = after;
        Some((attributes, inside))
    })
}

/// The value of the attribute of this name.
pub fn attribute(attributes: &str, name: &str) -> Option<String> {
    let mut rest = attributes;
    loop {
        let (key, after) = rest.split_once('=')?;
        let after = after.trim_start();
        let quote = after.chars().next().filter(|it| matches!(it, '"' | '\''))?;
        let (value, after) = after[1..].split_once(quote)?;
        if key.trim() == name {
            return unescape(value);
        }
        rest = after;
    }
}

/// The text of the first element of this name.
pub fn text(xml: &str, name: &str) -> Option<String> {
    unescape(elements(xml, name).next()?)
}

/// The text an inside of an element stands for.
pub fn unescape(inside: &str) -> Option<String> {
    let bare = inside.trim().strip_prefix("<![CDATA[");
    if let Some(bare) = bare.and_then(|it| it.strip_suffix("]]>")) {
        return Some(bare.to_string());
    }
    let mut rest = inside;
    let mut out = String::with_capacity(rest.len());
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let (entity, after) = after.split_once(';')?;
        out.push(match entity {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let number = entity.strip_prefix('#')?;
                let number = match number.strip_prefix('x') {
                    Some(hex) => u32::from_str_radix(hex, 16),
                    None => number.parse(),
                };
                char::from_u32(number.ok()?)?
            }
        });
        rest = after;
    }
    out.push_str(rest);
    Some(out)
}

/// `text` as the inside of an element.
pub fn escape(text: &str) -> String {
    let text = text.replace('&', "&amp;").replace('<', "&lt;");
    text.replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elements_are_found_and_their_texts_read() {
        let xml = "<?xml version=\"1.0\"?><List xmlns=\"a\"><Part><PartNumber>1</PartNumber>\
                   <ETag>&#34;a&quot;</ETag></Part><Part><ETag>&#x3c;&lt;b</ETag></Part></List>";
        let tags: Vec<_> = elements(xml, "Part")
            .map(|part| text(part, "ETag"))
            .collect();
        assert_eq!(tags, [Some("\"a\"".to_string()), Some("<<b".to_string())]);
        assert_eq!(text(xml, "PartNumber").as_deref(), Some("1"));
        assert_eq!(
            text(&format!("<A>{}</A>", escape("<&\">")), "A").as_deref(),
            Some("<&\">")
        );
        for bad in [
            "",
            "<A>",
            "</A><A>",
            "<A>&</A>",
            "<A>&x;</A>",
            "<A>&#xd800;</A>",
            "<A>&#;</A>",
        ] {
            assert_eq!(text(bad, "A"), None, "{bad}");
        }
    }

    #[test]
    fn attributes_are_read() {
        let xml = "<ab c='no'/><a b = \"1>&amp;\" c='\"'>x</a><a/><a\nb=\"2\" />";
        let found: Vec<_> = tags(xml, "a")
            .map(|(head, inside)| (attribute(head, "b"), inside))
            .collect();
        let expected = [
            (Some("1>&".to_string()), "x"),
            (None, ""),
            (Some("2".to_string()), ""),
        ];
        assert_eq!(found, expected);
        for bad in ["<a", "<a b=\"", "<a b=\">", "<a>", "<a b='</a>"] {
            assert_eq!(tags(bad, "a").next(), None, "{bad}");
        }
        for bad in ["", "b", "b=", "b=1", "b='", "b=ж"] {
            assert_eq!(attribute(bad, "b"), None, "{bad}");
        }
        assert_eq!(unescape(" <![CDATA[a & b]]>").as_deref(), Some("a & b"));
    }
}
