//! Contract tests for the block Markdown model used by the WYSIWYG spec
//! editor: pure public API, no GPUI, no third-party parser.
//!
//! The central promise is byte-for-byte identity between the parsed document
//! and its serialisation, so most tests assert it alongside their feature.

use cascade_core::{BlockKind, Document};

/// About sixty lines exercising every supported block, lapped with accents and
/// emoji, plus a code block that contains `#` lines and blank lines.
const FIXTURE: &str = r##"# Niveau 1

## Niveau 2 — accents é à ü

### Niveau 3

#### Niveau 4

##### Niveau 5

###### Niveau 6

Un paragraphe qui s'étire
sur deux lignes douces.

- premier
  - imbriqué
  - autre imbriqué
* étoile
+ plus
1. un
2. deux
12. douze

- [ ] à faire
- [x] fait ✔️

> une citation sur
> deux lignes 🚀

```rust
fn main() {
    // # pas un titre

    println!("héllo 😀");
}
```

---

Fin du document.
"##;

#[test]
fn parse_round_trips_byte_for_byte() {
    let document = Document::parse(FIXTURE);
    assert_eq!(document.to_markdown(), FIXTURE);
    assert_eq!(document.source, FIXTURE);
    assert!(
        document.blocks.len() >= 20,
        "{} blocks",
        document.blocks.len()
    );

    let reparsed = Document::parse(&document.to_markdown());
    assert_eq!(reparsed.blocks, document.blocks);
}

#[test]
fn offsets_slice_the_document() {
    let document = Document::parse(FIXTURE);
    for (index, block) in document.blocks.iter().enumerate() {
        assert_eq!(
            &document.source[block.start..block.end],
            block.source.as_str(),
            "block {index} ({:?})",
            block.kind
        );
        assert_eq!(block.end - block.start, block.source.len());
    }

    // Multibyte text: every boundary must be a character boundary.
    let source = "é — 🚀\n\n## titre é\n\n> 🚀 citation\n\n- item 😀\n";
    let document = Document::parse(source);
    assert_eq!(document.to_markdown(), source);
    for block in &document.blocks {
        assert_eq!(
            &document.source[block.start..block.end],
            block.source.as_str()
        );
    }
}

#[test]
fn fenced_code_is_atomic() {
    let source = "avant\n\n```rust\n# pas un titre\n\nligne 😀\n```\n\naprès\n";
    let document = Document::parse(source);

    assert_eq!(document.blocks.len(), 3);
    assert_eq!(
        document.blocks[1].kind,
        BlockKind::CodeBlock {
            fence: "```".to_string(),
            info: "rust".to_string(),
        }
    );
    assert!(document.blocks[1].source.contains("# pas un titre"));
    assert!(document.blocks[1].source.contains("\n\nligne 😀"));
    assert_eq!(document.blocks[1].separator, "\n\n");
    assert_eq!(document.to_markdown(), source);

    // Tilde fences follow the same rules.
    let source = "~~~\n#dedans\n~~~\n";
    let document = Document::parse(source);
    assert_eq!(
        document.blocks[0].kind,
        BlockKind::CodeBlock {
            fence: "~~~".to_string(),
            info: String::new(),
        }
    );
    assert_eq!(document.to_markdown(), source);
}

#[test]
fn unclosed_fence_reaches_eof() {
    let source = "intro\n\n```\n# pas un titre\n\nfin sans clôture\n";
    let document = Document::parse(source);

    assert_eq!(document.blocks.len(), 2);
    assert!(document.blocks[1].kind.is_code());
    assert!(document.blocks[1].source.contains("fin sans clôture"));
    assert_eq!(document.to_markdown(), source);
}

#[test]
fn list_items_are_individual_blocks() {
    let document = Document::parse("- a\n- b\n12. item\n- [x] fait\n- [ ] à faire\n");

    assert_eq!(document.blocks.len(), 5);
    assert_eq!(document.blocks[0].kind, BlockKind::BulletItem { indent: 0 });
    assert_eq!(document.blocks[1].kind, BlockKind::BulletItem { indent: 0 });
    assert_eq!(
        document.blocks[2].kind,
        BlockKind::OrderedItem {
            indent: 0,
            number: 12,
        }
    );
    assert_eq!(
        document.blocks[3].kind,
        BlockKind::TaskItem {
            indent: 0,
            checked: true,
        }
    );
    assert_eq!(
        document.blocks[4].kind,
        BlockKind::TaskItem {
            indent: 0,
            checked: false,
        }
    );
    for block in &document.blocks[..4] {
        assert_eq!(block.separator, "\n");
    }
    assert_eq!(
        document.to_markdown(),
        "- a\n- b\n12. item\n- [x] fait\n- [ ] à faire\n"
    );

    // Nested items keep their indentation.
    let document = Document::parse("- parent\n  - enfant\n");
    assert_eq!(document.blocks[1].kind, BlockKind::BulletItem { indent: 2 });
    assert_eq!(document.blocks[1].separator, "\n");
}

#[test]
fn heading_requires_space() {
    let document = Document::parse("#hashtag\n\n####### x\n\n# Titre\n\n###### Six\n\n#\n");

    assert_eq!(document.blocks[0].kind, BlockKind::Paragraph);
    assert_eq!(document.blocks[0].source, "#hashtag");
    assert_eq!(document.blocks[1].kind, BlockKind::Paragraph);
    assert_eq!(document.blocks[1].source, "####### x");
    assert_eq!(document.blocks[2].kind, BlockKind::Heading { level: 1 });
    assert_eq!(document.blocks[3].kind, BlockKind::Heading { level: 6 });
    assert_eq!(document.blocks[4].kind, BlockKind::Heading { level: 1 });
}

#[test]
fn paragraphs_absorb_soft_wrapped_lines() {
    let source = "ligne un\nligne deux 🚀\n\n nouveau paragraphe\n\n";
    let document = Document::parse(source);

    assert_eq!(document.blocks.len(), 2);
    assert_eq!(document.blocks[0].source, "ligne un\nligne deux 🚀");
    assert_eq!(document.blocks[0].separator, "\n\n");
    assert_eq!(document.blocks[1].source, " nouveau paragraphe");
    assert_eq!(document.blocks[1].separator, "\n\n");
    assert_eq!(document.to_markdown(), source);
}

#[test]
fn quotes_and_thematic_breaks_stay_simple() {
    let source = "> une\n> deux\n\ntexte\n\n---\n\n***\n\n___\n";
    let document = Document::parse(source);

    assert_eq!(document.blocks[0].kind, BlockKind::Quote);
    assert_eq!(document.blocks[0].source, "> une\n> deux");
    assert_eq!(document.blocks[1].kind, BlockKind::Paragraph);
    assert_eq!(document.blocks[2].kind, BlockKind::ThematicBreak);
    assert_eq!(document.blocks[3].kind, BlockKind::ThematicBreak);
    assert_eq!(document.blocks[4].kind, BlockKind::ThematicBreak);
    assert_eq!(document.to_markdown(), source);

    // `- - -` is a break, `- item` is not, and two dashes are not enough.
    let document = Document::parse("- - -\n\n--\n");
    assert_eq!(document.blocks[0].kind, BlockKind::ThematicBreak);
    assert_eq!(document.blocks[1].kind, BlockKind::Paragraph);
}

#[test]
fn replace_block_rewrites_source() {
    let mut document = Document::parse("a\n\nb\n");

    let range = document.replace_block(0, "remplacé 😀");
    assert_eq!(range, 0..1);
    assert_eq!(document.to_markdown(), "remplacé 😀\n\nb\n");

    for block in &document.blocks {
        assert_eq!(
            &document.source[block.start..block.end],
            block.source.as_str()
        );
    }

    // The kind follows the new text when it parses as a single block.
    let expected = document.blocks[1].start..document.blocks[1].end;
    let range = document.replace_block(1, "## Titre");
    assert_eq!(range, expected);
    assert_eq!(document.blocks[1].kind, BlockKind::Heading { level: 2 });
    assert_eq!(document.to_markdown(), "remplacé 😀\n\n## Titre\n");

    // Out of bounds never panics and changes nothing.
    let before = document.to_markdown();
    assert_eq!(document.replace_block(99, "x"), 0..0);
    assert_eq!(document.to_markdown(), before);
}

#[test]
fn insert_and_remove_keep_spacing() {
    let mut document = Document::parse("- a\n- b\n");
    let index = document.insert_block_after(0, BlockKind::BulletItem { indent: 0 });

    assert_eq!(index, 1);
    assert_eq!(document.blocks.len(), 3);
    assert_eq!(document.blocks[0].separator, "\n");
    assert_eq!(document.blocks[1].source, "- ");
    assert_eq!(document.blocks[1].separator, "\n");
    assert_eq!(document.to_markdown(), "- a\n- \n- b\n");

    let active = document.remove_block(1);
    assert_eq!(active, 1);
    assert_eq!(document.to_markdown(), "- a\n- b\n");

    // Between paragraphs the inserted block gets a blank line on each side,
    // and removing it does not leave a double blank line.
    let mut document = Document::parse("un\n\ndeux\n");
    document.insert_block_after(0, BlockKind::Paragraph);
    assert_eq!(document.blocks[0].separator, "\n\n");
    assert_eq!(document.to_markdown(), "un\n\n\n\ndeux\n");

    document.remove_block(1);
    assert_eq!(document.to_markdown(), "un\n\ndeux\n");

    // A closed fence is inserted for code so nothing is swallowed.
    let mut document = Document::parse("un\n");
    document.insert_block_after(
        0,
        BlockKind::CodeBlock {
            fence: "```".to_string(),
            info: "rust".to_string(),
        },
    );
    assert_eq!(document.blocks[1].source, "```rust\n```");
    assert_eq!(document.to_markdown(), "un\n\n```rust\n```\n");
    assert!(document.blocks[1].kind.is_code());
}

#[test]
fn toggle_inline_adds_and_removes() {
    assert_eq!(cascade_core::markdown::toggle_inline("x", "**"), "**x**");
    assert_eq!(cascade_core::markdown::toggle_inline("**x**", "**"), "x");
    assert_eq!(cascade_core::markdown::toggle_inline("", "**"), "");
    assert_eq!(cascade_core::markdown::toggle_inline("titre", ""), "titre");
    // A marker that is already present is never doubled.
    assert_eq!(
        cascade_core::markdown::toggle_inline("a **b** c", "**"),
        "a **b** c"
    );
    assert_eq!(cascade_core::markdown::wrap_inline("é", "_"), "_é_");
    assert_eq!(cascade_core::markdown::wrap_inline("_é_", "_"), "_é_");
    assert_eq!(cascade_core::markdown::wrap_inline("", "_"), "");
}

#[test]
fn empty_document_has_one_editable_paragraph() {
    let document = Document::parse("");

    assert_eq!(document.blocks.len(), 1);
    assert_eq!(document.blocks[0].kind, BlockKind::Paragraph);
    assert_eq!(document.blocks[0].source, "");
    assert_eq!(document.blocks[0].start, 0);
    assert_eq!(document.blocks[0].end, 0);
    assert_eq!(document.blocks[0].separator, "");
    assert_eq!(document.to_markdown(), "");

    assert!(document.block(0).is_some());
    assert!(document.block(1).is_none());

    // Inserting into the empty document reuses the placeholder.
    let mut document = document;
    let index = document.insert_block_after(0, BlockKind::Heading { level: 2 });
    assert_eq!(index, 0);
    assert_eq!(document.blocks.len(), 1);
    assert_eq!(document.to_markdown(), "## ");
}

#[test]
fn trailing_blank_lines_survive_the_round_trip() {
    for source in [
        "a\n\n\n",
        "a",
        "\n\n",
        "  \n",
        "# t\n\n\n",
        "a\r\n\r\nb\r\n",
    ] {
        assert_eq!(Document::parse(source).to_markdown(), source);
    }
}

#[test]
fn removing_every_block_keeps_one_editable_placeholder() {
    let mut document = Document::parse("seul\n");
    assert_eq!(document.remove_block(0), 0);
    assert_eq!(document.blocks.len(), 1);
    assert_eq!(document.blocks[0].kind, BlockKind::Paragraph);
    assert_eq!(document.blocks[0].source, "");
    assert_eq!(document.blocks[0].start, 0);
    assert_eq!(document.blocks[0].end, 0);
    assert_eq!(document.blocks[0].separator, "\n");
    assert_eq!(document.to_markdown(), "\n");

    // Removing the last block of a longer document drops its blank line too.
    let mut document = Document::parse("a\n\nb\n\nc\n");
    assert_eq!(document.remove_block(2), 1);
    assert_eq!(document.to_markdown(), "a\n\nb\n");
}

#[test]
fn generated_documents_round_trip_and_stay_sliceable() {
    const TOKENS: &[&str] = &[
        "# ",
        "## ",
        "###### ",
        "####### ",
        "- ",
        "* ",
        "+ ",
        "1. ",
        "12. ",
        "- [ ] ",
        "- [x] ",
        "> ",
        "```",
        "~~~",
        "---",
        "***",
        "___",
        "texte",
        "é — 🚀",
        "  ",
        "",
        "\n",
    ];
    let mut seed = 0x2545_f491_4f6c_dd1du64;

    for _ in 0..200 {
        let mut source = String::new();
        let token_count = (seed % 40) as usize + 1;
        for _ in 0..token_count {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            source.push_str(TOKENS[(seed % TOKENS.len() as u64) as usize]);
            if seed.is_multiple_of(3) {
                source.push('\n');
            }
        }

        let document = Document::parse(&source);
        assert_eq!(document.to_markdown(), source, "source: {source:?}");
        assert!(!document.blocks.is_empty());
        for block in &document.blocks {
            assert_eq!(
                &document.source[block.start..block.end],
                block.source.as_str(),
                "source: {source:?}"
            );
        }
    }
}

#[test]
fn block_kind_helpers_guide_editing() {
    assert_eq!(BlockKind::Heading { level: 2 }.prefix(), "## ");
    assert_eq!(BlockKind::Quote.prefix(), "> ");
    assert_eq!(BlockKind::BulletItem { indent: 2 }.prefix(), "- ");
    assert_eq!(
        BlockKind::OrderedItem {
            indent: 0,
            number: 3
        }
        .prefix(),
        "3. "
    );
    assert_eq!(
        BlockKind::TaskItem {
            indent: 0,
            checked: false
        }
        .prefix(),
        "- [ ] "
    );
    assert_eq!(
        BlockKind::TaskItem {
            indent: 0,
            checked: true
        }
        .prefix(),
        "- [x] "
    );
    assert_eq!(
        BlockKind::CodeBlock {
            fence: "```".to_string(),
            info: String::new(),
        }
        .prefix(),
        "```"
    );
    assert_eq!(BlockKind::Paragraph.prefix(), "");

    assert!(BlockKind::CodeBlock {
        fence: "~~~".to_string(),
        info: "rs".to_string(),
    }
    .is_code());
    assert!(!BlockKind::Quote.is_code());

    assert_eq!(
        BlockKind::BulletItem { indent: 4 }.continuation(),
        BlockKind::BulletItem { indent: 4 }
    );
    assert_eq!(
        BlockKind::OrderedItem {
            indent: 0,
            number: 2
        }
        .continuation(),
        BlockKind::OrderedItem {
            indent: 0,
            number: 3
        }
    );
    assert_eq!(
        BlockKind::TaskItem {
            indent: 0,
            checked: true
        }
        .continuation(),
        BlockKind::TaskItem {
            indent: 0,
            checked: false
        }
    );
    assert_eq!(
        BlockKind::Heading { level: 3 }.continuation(),
        BlockKind::Paragraph
    );
}
