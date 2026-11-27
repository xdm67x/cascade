//! The spec stays raw Markdown in `tickets.spec`: a spec that is opened in the
//! WYSIWYG editor and not edited must come back byte for byte. The editor's
//! `source()` concatenates `block.source + block.separator`, which is exactly
//! `Document::to_markdown`, so that function is what these tests pin.

use cascade_core::Document;

/// Realistic agent-written specs.
fn specs() -> Vec<(&'static str, String)> {
    let plan = "## Contexte\n\nLe drawer rend un champ texte.\n\n## Plan\n\n1. Remplacer le champ\n2. Brancher la sauvegarde\n   - sous-point é à ü 😀\n- [ ] case à cocher\n- [x] case cochée\n\n> Note : ne pas toucher à `db.rs`.\n\n---\n\n## Tableau\n\n| Fichier | Rôle |\n| --- | --- |\n| `app.rs` | état |\n| `drawer.rs` | vue |\n\n## Code\n\n```rust\nfn main() {\n    // un commentaire\n\n    # pas un titre\n}\n```\n\n## Critères\n\n- `cargo test` passe\n";
    vec![
        ("lf", plan.to_string()),
        ("crlf", plan.replace('\n', "\r\n")),
        ("no trailing newline", plan.trim_end().to_string()),
        ("trailing blank lines", format!("{plan}\n\n")),
        ("leading blank lines", format!("\n\n{plan}")),
        (
            "trailing spaces",
            "Titre  \n\nTexte avec espaces   \n".to_string(),
        ),
        ("tabs", "- a\n\t- b\n\n\tcode indenté\n".to_string()),
        ("empty", String::new()),
        ("only newlines", "\n\n\n".to_string()),
    ]
}

#[test]
fn untouched_spec_round_trips_byte_for_byte() {
    for (name, spec) in specs() {
        let document = Document::parse(&spec);
        assert_eq!(document.to_markdown(), spec, "to_markdown: {name}");
        let concatenated: String = document
            .blocks
            .iter()
            .map(|block| format!("{}{}", block.source, block.separator))
            .collect();
        assert_eq!(concatenated, spec, "block concatenation: {name}");
    }
}

#[test]
fn activating_then_validating_a_block_without_edit_changes_nothing() {
    // The editor only calls `replace_block` when the field text differs from the
    // block source; even if it did, rewriting a block with its own source must
    // be the identity.
    for (name, spec) in specs() {
        let mut document = Document::parse(&spec);
        for index in 0..document.blocks.len() {
            let source = document.blocks[index].source.clone();
            document.replace_block(index, &source);
            assert_eq!(document.to_markdown(), spec, "block {index}: {name}");
        }
    }
}
