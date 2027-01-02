//! The texts of elements can be read, and what is escaped comes back as it was.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tsr_wire::xml::{attribute, escape, tags, text};

fuzz_target!(|xml: &str| {
    for (attributes, part) in tags(xml, "a") {
        assert!(!part.contains("</a>"));
        let _ = attribute(attributes, "b");
        let _ = text(part, "b");
    }
    assert_eq!(text(&format!("<a>{}</a>", escape(xml)), "a").as_deref(), Some(xml));
});
