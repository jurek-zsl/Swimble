//! Client-side check of outgoing text against the server's limits, following
//! Murmur's `Server::isTextAllowed`, so an oversized message is explained
//! before it is sent instead of being refused afterwards.

#[derive(uniffi::Enum, Clone, Debug, PartialEq, Eq)]
pub enum MessageCheck {
    Ok,
    /// The server strips HTML: images would be lost.
    ImagesNotAllowed,
    /// Longer than the text limit (both in UTF-16 units).
    TextTooLong {
        length: u32,
        limit: u32,
    },
    /// Longer than the limit for messages with images.
    ImageTooLong {
        length: u32,
        limit: u32,
    },
}

/// The server's limits; 0 means unlimited.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextLimits {
    pub text: u32,
    pub image: u32,
    /// `None` until the server said so (then HTML is assumed allowed).
    pub allow_html: Option<bool>,
}

/// Murmur re-serializes the message inside a `<document>` element before it
/// measures the text without images.
const SERIALIZATION_OVERHEAD: usize = 64;

fn utf16_len(s: &str) -> u32 {
    s.encode_utf16().count().min(u32::MAX as usize) as u32
}

/// Text as Murmur's HTML filter leaves it, roughly: without tags.
fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    for (entity, c) in [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&nbsp;", " "),
        ("&amp;", "&"),
    ] {
        out = out.replace(entity, c);
    }
    out
}

/// UTF-16 length without the values of `<img src>`; `None` when it is not
/// well-formed XML (Murmur then refuses anything over the text limit).
fn length_without_images(html: &str) -> Option<u32> {
    let wrapped = format!("<document>{html}</document>");
    let doc = roxmltree::Document::parse(&wrapped).ok()?;
    let images: usize = doc
        .descendants()
        .filter(|n| n.has_tag_name("img"))
        .filter_map(|n| n.attribute("src"))
        .map(|src| src.encode_utf16().count())
        .sum();
    let total = html.encode_utf16().count() + SERIALIZATION_OVERHEAD;
    Some(total.saturating_sub(images) as u32)
}

pub fn check_message(html: &str, limits: TextLimits) -> MessageCheck {
    let too_long = |length: u32| {
        (limits.text != 0 && length > limits.text).then_some(MessageCheck::TextTooLong {
            length,
            limit: limits.text,
        })
    };
    if limits.allow_html == Some(false) {
        if html.contains("<img") {
            return MessageCheck::ImagesNotAllowed;
        }
        return too_long(utf16_len(&strip_tags(html))).unwrap_or(MessageCheck::Ok);
    }
    let length = utf16_len(html);
    let has_image = html.contains("<img");
    if limits.image != 0 && length > limits.image {
        return if has_image {
            MessageCheck::ImageTooLong {
                length,
                limit: limits.image,
            }
        } else {
            MessageCheck::TextTooLong {
                length,
                limit: if limits.text != 0 {
                    limits.text
                } else {
                    limits.image
                },
            }
        };
    }
    let Some(over) = too_long(length) else {
        return MessageCheck::Ok;
    };
    if !has_image {
        return over;
    }
    match length_without_images(html) {
        Some(text) => too_long(text).unwrap_or(MessageCheck::Ok),
        None => over,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const LIMITS: TextLimits = TextLimits {
        text: 100,
        image: 1000,
        allow_html: Some(true),
    };

    #[test]
    fn text_limit_counts_utf16_units() {
        assert_eq!(check_message(&"a".repeat(100), LIMITS), MessageCheck::Ok);
        assert!(matches!(
            check_message(&"a".repeat(101), LIMITS),
            MessageCheck::TextTooLong {
                length: 101,
                limit: 100
            }
        ));
        // Two UTF-16 units each.
        assert_eq!(check_message(&"😀".repeat(50), LIMITS), MessageCheck::Ok);
        assert!(matches!(
            check_message(&"😀".repeat(51), LIMITS),
            MessageCheck::TextTooLong { length: 102, .. }
        ));
    }

    #[test]
    fn image_data_does_not_count_as_text() {
        let image = |n: usize| format!("<img src=\"{}\"/>", "x".repeat(n));
        assert_eq!(check_message(&image(800), LIMITS), MessageCheck::Ok);
        assert!(matches!(
            check_message(&image(1000), LIMITS),
            MessageCheck::ImageTooLong { limit: 1000, .. }
        ));
        let with_text = format!("{}{}", image(300), "t".repeat(200));
        assert!(matches!(
            check_message(&with_text, LIMITS),
            MessageCheck::TextTooLong { .. }
        ));
        // Not well-formed: Murmur cannot subtract the image.
        let broken = format!("<br>{}", image(300));
        assert!(matches!(
            check_message(&broken, LIMITS),
            MessageCheck::TextTooLong { .. }
        ));
    }

    #[test]
    fn html_disabled_and_unlimited() {
        let plain = TextLimits {
            allow_html: Some(false),
            ..LIMITS
        };
        let marked_up = format!("<b><i>{}</i></b>", "a".repeat(100));
        assert_eq!(check_message(&marked_up, plain), MessageCheck::Ok);
        assert_eq!(
            check_message("<img src=\"x\"/>", plain),
            MessageCheck::ImagesNotAllowed
        );
        let unlimited = TextLimits::default();
        assert_eq!(
            check_message(&"a".repeat(1_000_000), unlimited),
            MessageCheck::Ok
        );
    }
}
